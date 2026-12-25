//! Internal docking drags, external data drags, and tab hover dwell.

use std::num::NonZeroU64;
use std::time::Duration;

use super::{Dockspace, RevisionChanges};
use crate::error::DockError;
#[cfg(feature = "multiview")]
use crate::events::DockEffect;
use crate::events::DockEvent;
use crate::geometry::{DropZone, LayoutDirection, LogicalPoint, LogicalRect};
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, next_identifier};
use crate::interaction::{
    ActiveDrag, DragCommitOutcome, DragHoverState, DragModifiers, DragSource, DragStatus,
    DragTarget, DragUpdate, DragViewport, DropSample, DwellTimer, ExternalDragPreview,
    ExternalDragState, ExternalDropTarget, TabDropSlot, can_dock_source_onto_node,
    can_dock_source_onto_root, can_drag_source, can_drop_into_tab_gap, can_split_root,
    clamp_tab_gap_index, collect_source_items, compute_contained_float_rect, drag_local_sample,
    resolve_surface_drop, step_active_drag, to_external_target, update_dwell_timer,
};
use crate::layout::{LayoutMetrics, SolvedOverlay, SurfaceLayout, solve_surface};
#[cfg(feature = "multiview")]
use crate::model::ViewportPlacement;
use crate::model::ZoomTarget;
use crate::resize::ActiveResize;
use crate::tree::{NodeKind, WorkspaceTree};

impl Dockspace {
    /// Returns whether an internal docking drag gesture is active.
    #[must_use]
    pub const fn is_dragging(&self) -> bool {
        self.active_drag.is_some()
    }

    /// Returns the monotonic session ID of the active internal docking drag.
    /// Pair it with [`Self::instance_id`] to bind deferred work to one gesture.
    /// Cancelling and starting another drag always issues a new ID, even for the same source.
    #[must_use]
    pub fn active_drag_id(&self) -> Option<NonZeroU64> {
        self.active_drag.as_ref().map(|drag| drag.drag_id)
    }

    /// Returns the active internal drag source, if a drag is in progress.
    #[must_use]
    pub fn active_drag_source(&self) -> Option<DragSource> {
        self.active_drag.as_ref().map(|d| d.source)
    }

    /// Returns the current cursor feedback while an internal drag is active.
    pub fn active_drag_hover_state(&self) -> Option<DragHoverState> {
        let drag = self.active_drag.as_ref()?;
        Some(
            if drag.hover_state == DragHoverState::Target
                && (drag.target.is_none()
                    || drag.viewport.as_ref().is_some_and(|viewport| {
                        !viewport.current(&self.config, self.revision.version)
                    }))
            {
                DragHoverState::PolicyRejected
            } else {
                drag.hover_state
            },
        )
    }

    /// Checks whether `source` can begin an interactive docking drag.
    pub fn can_drag(&self, source: DragSource) -> Result<(), DockError> {
        self.validate_drag_source(source).map(|_| ())
    }

    /// Starts a docking drag and returns the surface that owns `source`.
    /// Any explicit floating size must have finite, strictly positive dimensions.
    pub fn begin_drag(
        &mut self,
        source: DragSource,
        grab_offset: LogicalPoint,
        floating_size: Option<(f64, f64)>,
    ) -> Result<SurfaceId, DockError> {
        let source_surface = self.validate_drag_source(source)?;
        let size = floating_size.unwrap_or((360.0, 260.0));
        if !size.0.is_finite() || !size.1.is_finite() || size.0 <= 0.0 || size.1 <= 0.0 {
            return Err(DockError::InvalidLayout(
                "drag floating size must be finite and positive",
            ));
        }
        let drag_id = next_identifier(&self.next_drag_id)
            .ok_or(DockError::InvalidLayout("drag identifier space exhausted"))?;
        self.cancel_all_gestures();
        self.bump_gesture_generation();
        // Settle in-flight motion so drag hit-testing and painted geometry agree.
        #[cfg(feature = "motion")]
        self.settle_surface_motion(source_surface);
        self.active_drag = Some(ActiveDrag {
            scratch: Box::default(),
            solver: crate::interaction::DragSolver::default(),
            drag_id,
            floating_title_height: None,
            hover_state: DragHoverState::OutsideWorkspace,
            source,
            grab_offset,
            floating_size: size,
            viewport: None,
            modifiers: DragModifiers::default(),
            target: None,
            sample: None,
            overlay: SolvedOverlay::rejected(),
            dwell: None,
            #[cfg(feature = "multiview")]
            provisional: None,
        });
        Ok(source_surface)
    }

    /// Commits an active floating-frame move and starts a docking drag for the frame atomically.
    pub fn transition_floating_move_to_drag(
        &mut self,
        grab_offset: LogicalPoint,
        floating_size: Option<(f64, f64)>,
    ) -> Result<SurfaceId, DockError> {
        self.try_transaction(|staged| {
            let Some(ActiveResize::FloatingMove { floating, .. }) = staged.active_resize else {
                return Err(DockError::GestureConflict("no active floating move"));
            };
            staged.commit_resize()?;
            staged.begin_drag(DragSource::Floating(floating), grab_offset, floating_size)
        })
    }

    /// Updates an active docking drag with the latest pointer/desktop observation.
    pub fn update_drag(
        &mut self,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
    ) -> Result<DragStatus, DockError> {
        self.update_drag_with_restrictions(update, metrics, crate::DragRestrictions::default())
    }

    /// Updates a drag subject to additional deny-only host restrictions.
    pub fn update_drag_with_restrictions(
        &mut self,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
        restrictions: crate::DragRestrictions,
    ) -> Result<DragStatus, DockError> {
        self.update_prepared(update, metrics, restrictions, None)
    }

    fn update_prepared(
        &mut self,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
        restrictions: crate::DragRestrictions,
        prepared: Option<crate::layout::GestureLayout<'_>>,
    ) -> Result<DragStatus, DockError> {
        let Some(mut drag) = self.active_drag.take() else {
            return Err(DockError::GestureConflict("no active drag session"));
        };
        #[cfg(feature = "motion")]
        let previous = drag
            .viewport
            .as_ref()
            .map(|viewport| (viewport.surface, viewport.version));
        let mut solver = std::mem::take(&mut drag.solver);
        let result = step_active_drag(
            &mut self.tree,
            &self.policy,
            &self.config,
            &mut drag,
            update,
            metrics,
            self.revision.version,
            restrictions,
            prepared,
            &mut solver,
            #[cfg(feature = "multiview")]
            &mut self.effects,
        );
        drag.solver = solver;
        if result.is_ok() {
            drag.modifiers = update.modifiers;
            if let Some(viewport) = &drag.viewport {
                self.last_surface_bounds
                    .insert(viewport.surface, viewport.bounds);
                #[cfg(feature = "motion")]
                if previous != Some((viewport.surface, viewport.version)) {
                    self.settle_surface_motion(viewport.surface);
                }
            }
        } else {
            drag.clear_target();
            drag.hover_state = DragHoverState::OutsideWorkspace;
            #[cfg(feature = "multiview")]
            drag.hide_provisional(&mut self.effects);
        }
        self.active_drag = Some(drag);
        result
    }

    /// Returns the earliest armed dwell-to-activate-tab deadline across internal and external drags.
    #[must_use]
    pub fn next_timer_deadline(&self) -> Option<Duration> {
        self.live_drag_dwell()
            .into_iter()
            .chain(self.live_external_dwell())
            .map(|(_, timer)| timer.deadline())
            .min()
    }

    /// Fires elapsed dwell-to-activate-tab timers after rechecking visibility and live drop policy.
    /// Dwell selection advances layout version and events without changing keyboard focus.
    pub fn poll_timers(&mut self, now: Duration) -> bool {
        self.sample_dwell_timers(now);
        let internal = self
            .active_drag
            .as_mut()
            .and_then(|drag| drag.dwell.take_if(|timer| now >= timer.deadline()));
        let internal_fired = internal.is_some_and(|timer| {
            self.select_tab_internal(timer.tabs_node, timer.tab, false)
                .unwrap_or(false)
        });
        let external = self
            .external_drag
            .as_mut()
            .and_then(|drag| drag.dwell.take_if(|timer| now >= timer.deadline()));
        let external_fired = external.is_some_and(|timer| {
            self.select_tab_internal(timer.tabs_node, timer.tab, false)
                .unwrap_or(false)
        });
        internal_fired || external_fired
    }

    pub(super) fn sample_dwell_timers(&mut self, now: Duration) {
        self.prune_dwell_timers(None);
        if let Some(timer) = self
            .active_drag
            .as_mut()
            .and_then(|drag| drag.dwell.as_mut())
        {
            timer.sample(now);
        }
        if let Some(timer) = self
            .external_drag
            .as_mut()
            .and_then(|drag| drag.dwell.as_mut())
        {
            timer.sample(now);
        }
    }

    fn live_drag_dwell(&self) -> Option<(SurfaceId, DwellTimer)> {
        let drag = self.active_drag.as_ref()?;
        let timer = drag.dwell?;
        let viewport = drag.viewport.as_ref()?;
        let surface = viewport.surface;
        (viewport.current(&self.config, self.revision.version)
            && !drag.modifiers.suppress_docking
            && drag.overlay.drop_allowed
            && can_drag_source(&self.tree, &self.policy, drag.source)
            && self.dwell_target_is_valid(viewport, timer, Some(drag.source)))
        .then_some((surface, timer))
    }

    fn live_external_dwell(&self) -> Option<(SurfaceId, DwellTimer)> {
        let drag = self.external_drag.as_ref()?;
        let timer = drag.dwell?;
        let surface = drag.viewport.surface;
        (self.external_target_is_valid(drag)
            && drag.overlay.drop_allowed
            && self.dwell_target_is_valid(&drag.viewport, timer, None))
        .then_some((surface, timer))
    }

    fn dwell_target_is_valid(
        &self,
        viewport: &DragViewport,
        timer: DwellTimer,
        source: Option<DragSource>,
    ) -> bool {
        timer.can_activate(&self.tree, &self.policy, viewport)
            && can_drop_into_tab_gap(&self.tree, &self.policy, source, timer.tabs_node)
            && self.is_active_group(viewport.surface, timer.tabs_node)
    }

    fn dwell_matches_frame(
        layout: &SurfaceLayout,
        timer: DwellTimer,
        source: Option<DragSource>,
    ) -> bool {
        layout.tab_header_visible(timer.tabs_node, source)
            && layout
                .tabs(timer.tabs_node)
                .and_then(|tabs| tabs.header_bounds)
                == Some(timer.header_bounds)
    }

    pub(super) fn prune_dwell_timers(&mut self, layout: Option<&SurfaceLayout>) {
        let visible_in_frame = |source| {
            move |&(surface, timer): &(SurfaceId, DwellTimer)| {
                layout.is_none_or(|layout| {
                    layout.surface != surface || Self::dwell_matches_frame(layout, timer, source)
                })
            }
        };
        let internal = self
            .live_drag_dwell()
            .filter(visible_in_frame(self.active_drag_source()));
        if let Some(drag) = &mut self.active_drag {
            drag.dwell = internal.map(|(_, timer)| timer);
        }
        let external = self.live_external_dwell().filter(visible_in_frame(None));
        if let Some(drag) = &mut self.external_drag {
            drag.dwell = external.map(|(_, timer)| timer);
        }
    }

    /// Commits the active docking drag at its current resolved target atomically,
    /// re-validating live policy and target reachability before detaching the source.
    #[allow(clippy::too_many_lines)]
    pub fn commit_drag(&mut self) -> Result<DragCommitOutcome, DockError> {
        let Some(drag) = &self.active_drag else {
            return Ok(DragCommitOutcome::NoOp);
        };
        let Some(target) = drag.target.filter(|target| {
            let Some(viewport) = &drag.viewport else {
                return !matches!(target, DragTarget::TabGap { .. });
            };
            viewport.current(&self.config, self.revision.version)
                && match target {
                    DragTarget::TabGap { tabs_node, .. } => {
                        viewport.tab_header_enabled(&self.tree, &self.policy, *tabs_node)
                    }
                    _ => true,
                }
        }) else {
            self.cancel_all_gestures();
            return Ok(DragCommitOutcome::NoOp);
        };
        let source = drag.source;
        if matches!(target, DragTarget::ContainedFloat { .. }) {
            self.can_float(source)?;
        } else {
            self.can_drag(source)?;
        }
        let merge_tabs = !drag.modifiers.preserve_group_as_layout_tab;

        match target {
            DragTarget::TabGap {
                surface,
                tabs_node,
                index,
            } => {
                let index = clamp_tab_gap_index(&self.tree, Some(source), tabs_node, index);
                if let DragSource::Tab { tabs, key } = source
                    && tabs == tabs_node
                {
                    self.validate_node_drop(surface, tabs_node)?;
                    let mut staged = self.committed_tree_clone();
                    let old_index = match staged.nodes.get(&tabs).map(|n| &n.kind) {
                        Some(NodeKind::Tabs { children, .. }) => {
                            children.iter().position(|entry| entry.key == key)
                        }
                        _ => None,
                    };
                    let index = if old_index.is_some_and(|old| index > old) {
                        index - 1
                    } else {
                        index
                    };
                    let reordered = staged.reorder_tab(tabs, key, index)?;
                    let changes = self.commit_structural_tree(staged);
                    if reordered {
                        self.bump_revision(changes);
                    }
                    return Ok(DragCommitOutcome::Docked);
                }
                self.commit_node_drop(
                    source,
                    surface,
                    tabs_node,
                    DropZone::Center,
                    Some(index),
                    merge_tabs,
                )
            }
            DragTarget::Node {
                surface,
                node,
                zone,
            } => {
                if zone == DropZone::Center
                    && let DragSource::Tab { tabs, key } = source
                    && tabs == node
                {
                    self.validate_node_drop(surface, node)?;
                    self.validate_dock_target(source, node, zone)?;
                    let mut staged = self.committed_tree_clone();
                    staged.reorder_tab(tabs, key, usize::MAX)?;
                    if staged.is_tab_key_visible(key) {
                        staged.select_tab(tabs, key)?;
                    }
                    let changes = if matches!(self.zoomed(surface), Some(ZoomTarget::Item(_))) {
                        let moved_items = collect_source_items(&self.tree, source);
                        self.commit_dock_edit_revealing_payload(staged, surface, &moved_items)?
                    } else {
                        self.commit_structural_edit(staged)?
                    };
                    self.bump_revision(changes);
                    return Ok(DragCommitOutcome::Docked);
                }
                self.commit_node_drop(source, surface, node, zone, None, merge_tabs)
            }
            DragTarget::RootEdge {
                surface,
                root,
                side,
            } => {
                let target = self.tree.persistent_surface(surface)?;
                if !WorkspaceTree::surface_roots(target).any(|id| id == root) {
                    return Err(DockError::UnknownRoot(root));
                }
                self.dock_source_at_root_edge(source, root, side)?;
                Ok(DragCommitOutcome::Docked)
            }
            DragTarget::EmptySurface { surface } => {
                if self.tree.persistent_surface(surface)?.main_root.is_some() {
                    return Err(DockError::InvalidMove("drop surface is no longer empty"));
                }
                let mut staged = self.committed_tree_clone();
                let (payload, title) = Self::detach_drag_source_from(&mut staged, source)?;
                let placed = if matches!(source, DragSource::Pane(_)) {
                    payload
                } else {
                    staged.ensure_dockable_split_child(payload, title.clone())?
                };
                staged.install_main_root(surface, placed, title)?;
                let changes = self.commit_structural_edit(staged)?;
                self.bump_revision(changes);
                Ok(DragCommitOutcome::Docked)
            }
            DragTarget::ContainedFloat { surface, bounds } => {
                let target = self.tree.persistent_surface(surface)?;
                if let DragSource::Floating(floating) = source
                    && let Some(index) = target.contained.iter().position(|f| f.id == floating)
                {
                    let title_height = drag
                        .floating_title_height
                        .unwrap_or_else(|| self.effective_floating_title_height(floating));
                    let bounds = self.clamped_floating_bounds_with_title_height(
                        surface,
                        bounds,
                        title_height,
                    )?;
                    let next_work_rect = self.last_surface_bounds.get(&surface).copied();
                    let existing = &target.contained[index];
                    let bounds_changed =
                        existing.bounds != bounds || existing.work_rect != next_work_rect;
                    let raised = index + 1 < target.contained.len();
                    let mut staged = self.committed_tree_clone();
                    let surf = staged
                        .surfaces
                        .get_mut(&surface)
                        .ok_or(DockError::UnknownSurface(surface))?;
                    let mut frame = surf.contained.remove(index);
                    frame.bounds = bounds;
                    frame.work_rect = next_work_rect;
                    surf.contained.push(frame);
                    self.commit_tree(staged);
                    if bounds_changed {
                        self.events.push(DockEvent::FloatingUpdated {
                            surface,
                            floating,
                            bounds,
                        });
                        self.bump_revision(
                            RevisionChanges::GEOMETRY
                                | RevisionChanges::DURABLE
                                | if raised {
                                    RevisionChanges::Z_ORDER
                                } else {
                                    RevisionChanges::NONE
                                },
                        );
                    } else if raised {
                        self.events
                            .push(DockEvent::FloatingRaised { surface, floating });
                        self.bump_revision(RevisionChanges::Z_ORDER | RevisionChanges::DURABLE);
                    }
                    return Ok(DragCommitOutcome::Floated(floating));
                }
                self.float_source_with_height(
                    source,
                    surface,
                    bounds,
                    None,
                    drag.floating_title_height,
                )
                .map(DragCommitOutcome::Floated)
            }
            #[cfg(feature = "multiview")]
            DragTarget::NativeTearOff { outer_bounds, .. } => {
                let placement = drag
                    .provisional
                    .and_then(|p| self.tree.surfaces.get(&p.surface))
                    .and_then(|s| s.viewport_placement)
                    .unwrap_or_else(|| ViewportPlacement::physical(outer_bounds));
                let popped = self.pop_out_with_placement(source, Some(placement), None)?;
                self.effects
                    .push(DockEffect::ActivateSurface { surface: popped });
                Ok(DragCommitOutcome::PoppedOut(popped))
            }
        }
    }

    /// Cancels an active docking drag, leaving the workspace untouched and closing any provisional preview.
    pub fn cancel_drag(&mut self) -> bool {
        let Some(drag) = self.active_drag.take() else {
            return false;
        };
        self.cleanup_provisional(&drag);
        true
    }

    /// Queries 5-way `DropGuides` & dwell-to-activate-tab for an external data drag (`AnyDrag`),
    /// without mutating workspace topology.
    #[allow(clippy::too_many_arguments)]
    pub fn update_external_drag(
        &mut self,
        surface: SurfaceId,
        local_pos: LogicalPoint,
        surface_bounds: LogicalRect,
        direction: LayoutDirection,
        tab_slot: Option<TabDropSlot>,
        metrics: &dyn LayoutMetrics,
        now: Duration,
    ) -> Result<ExternalDragPreview, DockError> {
        let mut update = DragUpdate::local(surface, local_pos, surface_bounds, direction, now);
        update.tab_slot = tab_slot;
        self.update_external_drag_sample(&update, metrics)
    }

    /// Samples an external drag with the same host chrome and viewport checks as internal drags.
    pub fn update_external_drag_sample(
        &mut self,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
    ) -> Result<ExternalDragPreview, DockError> {
        let resolved = self.external_drop_state(update, metrics).inspect_err(|_| {
            self.external_drag = None;
        })?;
        #[cfg(feature = "motion")]
        if let Some(next) = &resolved
            && self.external_drag.as_ref().is_none_or(|old| {
                old.viewport.surface != next.viewport.surface
                    || old.viewport.version != next.viewport.version
            })
        {
            self.settle_surface_motion(next.viewport.surface);
        }
        self.external_drag = resolved;
        Ok(Self::external_preview(self.external_drag.as_ref()))
    }

    /// Resolves a host sample against current static measurements without changing
    /// the active drag, dwell deadlines, motion or recorded frames.
    pub fn resolve_external_drop(
        &self,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
    ) -> Result<ExternalDragPreview, DockError> {
        Ok(Self::external_preview(
            self.external_drop_state(update, metrics)?.as_ref(),
        ))
    }

    fn external_preview(drag: Option<&ExternalDragState>) -> ExternalDragPreview {
        let Some(drag) = drag else {
            return ExternalDragPreview {
                target: None,
                next_timer: None,
                overlay: SolvedOverlay::external_rejected(),
            };
        };
        let mut overlay = drag.overlay.clone();
        overlay.hovered_tab_dwell = drag.dwell.map(DwellTimer::indicator);
        ExternalDragPreview {
            target: drag.target,
            overlay,
            next_timer: drag.dwell.map(DwellTimer::deadline),
        }
    }

    fn external_drop_state(
        &self,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
    ) -> Result<Option<ExternalDragState>, DockError> {
        let Ok((surface, local_pos, surface_bounds)) = drag_local_sample(update) else {
            return Ok(None);
        };
        self.tree.persistent_surface(surface)?;
        let empty = crate::layout::FrozenLayout::default();
        let layout = solve_surface(
            &self.tree,
            &self.policy,
            &self.config,
            surface,
            surface_bounds,
            update.direction,
            metrics,
            self.active_frozen_layout(surface).unwrap_or(&empty),
        )?;
        let viewport = DragViewport::new(&layout, &self.config, self.revision.version);
        let mut dwell = self
            .external_drag
            .as_ref()
            .filter(|drag| drag.viewport == viewport)
            .and_then(|drag| drag.dwell);
        let tab_slot = update.tab_slot;
        let (target, mut overlay) = resolve_surface_drop(
            &self.tree,
            &self.policy,
            &self.config,
            &layout,
            local_pos,
            tab_slot,
            None,
            None,
            !update.modifiers.suppress_docking,
            &mut crate::interaction::DragScratch::default(),
        )
        .unwrap_or_else(|_| (None, SolvedOverlay::external_rejected()));
        update_dwell_timer(
            &self.tree,
            &self.config,
            &mut dwell,
            overlay.tab_gap,
            tab_slot,
            update.now,
        );
        overlay.is_external_drag = true;
        Ok(Some(ExternalDragState {
            viewport,
            target: target.and_then(to_external_target),
            sample: target.map(|target| DropSample {
                tab_slot,
                point: local_pos,
                previous: None,
                target,
            }),
            overlay,
            dwell,
        }))
    }

    fn external_target_is_valid(&self, drag: &ExternalDragState) -> bool {
        let Some(target) = drag.target else {
            return false;
        };
        if self.policy.locked
            || !self.policy.allow_docking
            || !drag.viewport.current(&self.config, self.revision.version)
        {
            return false;
        }
        let Ok(surface) = self.tree.persistent_surface(target.surface) else {
            return false;
        };
        if let Some(node) = target.node {
            if self.validate_node_drop(target.surface, node).is_err() {
                return false;
            }
            if target.tab_index.is_some() {
                return drag
                    .viewport
                    .tab_header_enabled(&self.tree, &self.policy, node)
                    && can_drop_into_tab_gap(&self.tree, &self.policy, None, node);
            }
            return can_dock_source_onto_node(&self.tree, &self.policy, None, node)
                && if target.zone == DropZone::Center {
                    self.validate_center_drop(node).is_ok()
                } else {
                    self.validate_split_drop(node).is_ok()
                };
        }
        if let Some(root) = target.root {
            return surface.main_root == Some(root)
                && can_split_root(&self.tree, &self.policy, root)
                && can_dock_source_onto_root(&self.tree, &self.policy, None, root);
        }
        surface.main_root.is_none()
    }

    /// Clears the external drag overlay and returns the target if it is still permitted.
    pub fn clear_external_drag(&mut self) -> Option<ExternalDropTarget> {
        self.external_drag
            .take()
            .filter(|drag| self.external_target_is_valid(drag))
            .and_then(|drag| drag.target)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn target_matches_frame(
        &self,
        layout: &SurfaceLayout,
        viewport: &DragViewport,
        sample: Option<DropSample>,
        overlay: &SolvedOverlay,
        source: Option<DragSource>,
        title_height: Option<f64>,
        scratch: &mut crate::interaction::DragScratch,
    ) -> bool {
        let Some(sample) = sample else { return true };
        if let DragTarget::ContainedFloat { bounds, .. } = sample.target {
            let (Some(drag), Some(height)) = (&self.active_drag, title_height) else {
                return false;
            };
            // The viewport comparison already checked the original padded clamping bounds.
            return drag.floating_title_height == Some(height)
                || compute_contained_float_rect(
                    sample.point,
                    drag.grab_offset,
                    drag.floating_size,
                    layout.padded_bounds,
                    &self.config,
                    height,
                ) == bounds;
        }
        let allowed = source.is_none_or(|source| can_drag_source(&self.tree, &self.policy, source));
        if let Some(gap) = overlay.tab_gap {
            // Hosts may supply a container-center point along with a native insertion slot.
            return allowed
                && !self.policy.locked
                && self.policy.allow_docking
                && layout.hit_owner_at(sample.point, source) == overlay.target_owner
                && viewport.tab_header_enabled(&self.tree, &self.policy, gap.tabs_node)
                && layout.tab_header_visible(gap.tabs_node, source)
                && layout
                    .tabs(gap.tabs_node)
                    .and_then(|tabs| tabs.header_bounds)
                    == Some(gap.header_bounds)
                && clamp_tab_gap_index(
                    &self.tree,
                    source,
                    gap.tabs_node,
                    sample.tab_slot.map_or(gap.index, |slot| slot.index),
                ) == gap.index
                && can_drop_into_tab_gap(&self.tree, &self.policy, source, gap.tabs_node);
        }
        resolve_surface_drop(
            &self.tree,
            &self.policy,
            &self.config,
            layout,
            sample.point,
            sample.tab_slot,
            sample.previous,
            source,
            allowed,
            scratch,
        )
        .is_ok_and(|(target, solved)| {
            let matches = target == Some(sample.target)
                && solved.target_owner == overlay.target_owner
                && solved.drop_preview == overlay.drop_preview;
            scratch.recycle(solved);
            matches
        })
    }

    pub(super) fn overlay_for_surface(
        &self,
        layout: &SurfaceLayout,
        title_heights: &[(FloatingId, f64)],
        metrics: &dyn LayoutMetrics,
        scratch: &mut crate::interaction::DragScratch,
    ) -> Option<SolvedOverlay> {
        if self.active_drag.is_none() && self.external_drag.is_none() {
            return None;
        }
        let matches = |v: &DragViewport| v.matches(layout, &self.config, self.revision.version);
        let (viewport, overlay, dwell, source, sample) = if let Some(drag) = &self.active_drag
            && let Some(viewport) = drag.viewport.as_ref().filter(|v| matches(v))
        {
            (
                viewport,
                &drag.overlay,
                self.live_drag_dwell(),
                Some(drag.source),
                drag.sample,
            )
        } else if let Some(ext) = &self.external_drag
            && matches(&ext.viewport)
        {
            if ext.target.is_some() && !self.external_target_is_valid(ext) {
                return Some(SolvedOverlay::external_rejected());
            }
            (
                &ext.viewport,
                &ext.overlay,
                self.live_external_dwell(),
                None,
                ext.sample,
            )
        } else {
            return None;
        };
        let title_height = self
            .active_drag
            .as_ref()
            .filter(|drag| source.is_some() && drag.floating_title_height.is_some())
            .map(|drag| {
                drag.measure_title_height(
                    &self.tree,
                    layout.surface,
                    title_heights,
                    metrics,
                    &self.config,
                )
            });
        if !self.target_matches_frame(
            layout,
            viewport,
            sample,
            overlay,
            source,
            title_height,
            scratch,
        ) {
            return Some(SolvedOverlay {
                is_external_drag: overlay.is_external_drag,
                ..SolvedOverlay::rejected()
            });
        }
        let mut overlay = scratch.copy_overlay(overlay);
        overlay.hovered_tab_dwell = dwell
            .filter(|(_, timer)| Self::dwell_matches_frame(layout, *timer, source))
            .map(|(_, timer)| timer.indicator());
        Some(overlay)
    }

    #[cfg(feature = "motion")]
    pub(super) fn drag_targets_surface(&self, surface: SurfaceId) -> bool {
        self.active_drag
            .as_ref()
            .and_then(|drag| drag.viewport.as_ref())
            .is_some_and(|viewport| viewport.surface == surface)
            || self
                .external_drag
                .as_ref()
                .is_some_and(|drag| drag.viewport.surface == surface)
    }

    pub(super) fn discard_drop_target(&mut self, surface: SurfaceId) {
        self.revalidate_drag_targets(surface, None);
    }

    pub(super) fn revalidate_drag_targets(
        &mut self,
        surface: SurfaceId,
        dwell_tabs: Option<NodeId>,
    ) {
        #[cfg(feature = "motion")]
        if self.drag_targets_surface(surface) {
            self.settle_surface_motion(surface);
        }
        let retained_gap = dwell_tabs.filter(|node| self.is_active_group(surface, *node));
        let keep_gap = |viewport: &DragViewport, overlay: &SolvedOverlay, source| {
            retained_gap.is_some_and(|node| {
                overlay.tab_gap.is_some_and(|gap| gap.tabs_node == node)
                    && viewport.tab_header_enabled(&self.tree, &self.policy, node)
                    && can_drop_into_tab_gap(&self.tree, &self.policy, source, node)
            })
        };
        if let Some(drag) = &mut self.active_drag
            && let Some(viewport) = &drag.viewport
            && viewport.surface == surface
        {
            if keep_gap(viewport, &drag.overlay, Some(drag.source)) {
                drag.dwell = None;
            } else {
                drag.invalidate_target();
            }
        }
        if let Some(drag) = &mut self.external_drag
            && drag.viewport.surface == surface
        {
            if keep_gap(&drag.viewport, &drag.overlay, None) {
                drag.dwell = None;
            } else {
                drag.invalidate_target();
            }
        }
    }

    fn commit_node_drop(
        &mut self,
        source: DragSource,
        surface: SurfaceId,
        node: NodeId,
        zone: DropZone,
        index: Option<usize>,
        merge_tabs: bool,
    ) -> Result<DragCommitOutcome, DockError> {
        self.validate_node_drop(surface, node)?;
        self.validate_dock_target(source, node, zone)?;
        let staged = self.stage_source_move_into_node(source, node, zone, index, merge_tabs)?;
        let exit_zoom = match self.zoomed(surface) {
            Some(ZoomTarget::Item(_)) => true,
            Some(target) if !self.zoom_target_permitted_in(&staged, surface, target) => true,
            Some(ZoomTarget::Node(target)) => {
                target == node
                    && (zone != DropZone::Center
                        || matches!(self.tree.nodes[&target].kind, NodeKind::Pane { .. }))
            }
            _ => false,
        };
        let changes = if exit_zoom {
            let moved_items = collect_source_items(&self.tree, source);
            self.commit_dock_edit_revealing_payload(staged, surface, &moved_items)?
        } else {
            self.commit_structural_edit(staged)?
        };
        self.bump_revision(changes);
        Ok(DragCommitOutcome::Docked)
    }

    pub(super) fn stage_source_move_into_node(
        &self,
        source: DragSource,
        node: NodeId,
        zone: DropZone,
        index: Option<usize>,
        merge_tabs: bool,
    ) -> Result<WorkspaceTree, DockError> {
        let mut staged = self.committed_tree_clone();
        let (payload, title) = Self::detach_drag_source_from(&mut staged, source)?;
        let wrap_pane = !matches!(source, DragSource::Pane(_));
        // Moving a layout tab transfers its existing entry to the target tab bar.
        let merge_tabs = merge_tabs
            || matches!(
                source,
                DragSource::Tab {
                    key: crate::TabKey::Layout(_),
                    ..
                }
            );
        staged.dock_node_into_target(payload, title, node, zone, index, merge_tabs, wrap_pane)?;
        Ok(staged)
    }

    fn validate_node_drop(&self, surface: SurfaceId, node: NodeId) -> Result<(), DockError> {
        let target = self.tree.persistent_surface(surface)?;
        if !WorkspaceTree::surface_roots(target).any(|id| self.tree.root_contains_node(id, node)) {
            return Err(DockError::UnknownNode(node));
        }
        Ok(())
    }

    pub(super) fn validate_center_drop(&self, node: NodeId) -> Result<(), DockError> {
        if !matches!(
            self.tree.nodes.get(&node).map(|n| &n.kind),
            Some(NodeKind::Pane { .. } | NodeKind::Tabs { .. } | NodeKind::Grid { .. })
        ) {
            return Err(DockError::InvalidMove(
                "center drop requires a Tabs, Pane, or Grid target",
            ));
        }
        if !crate::interaction::can_drop_at_center(&self.tree, &self.policy, node) {
            return Err(DockError::PolicyRejected("policy forbids center drop"));
        }
        Ok(())
    }

    pub(super) fn validate_split_drop(&self, node: NodeId) -> Result<(), DockError> {
        if !crate::interaction::can_split_node(&self.tree, &self.policy, node) {
            return Err(DockError::PolicyRejected("policy forbids split drop"));
        }
        Ok(())
    }

    pub(super) fn validate_dock_target(
        &self,
        source: DragSource,
        node: NodeId,
        zone: DropZone,
    ) -> Result<(), DockError> {
        self.validate_class_affinity(source, node)?;
        if zone == DropZone::Center {
            self.validate_center_drop(node)
        } else {
            self.validate_split_drop(node)
        }
    }

    pub(super) fn validate_class_affinity(
        &self,
        source: DragSource,
        node: NodeId,
    ) -> Result<(), DockError> {
        if !crate::interaction::can_dock_source_onto_node(
            &self.tree,
            &self.policy,
            Some(source),
            node,
        ) {
            return Err(DockError::PolicyRejected(
                "docking class affinity forbids dropping here",
            ));
        }
        Ok(())
    }

    pub(super) fn validate_root_class_affinity(
        &self,
        source: DragSource,
        root: RootId,
    ) -> Result<(), DockError> {
        if !crate::interaction::can_dock_source_onto_root(
            &self.tree,
            &self.policy,
            Some(source),
            root,
        ) {
            return Err(DockError::PolicyRejected(
                "docking class affinity forbids dropping on this root",
            ));
        }
        Ok(())
    }

    pub(super) fn validate_drag_source(&self, source: DragSource) -> Result<SurfaceId, DockError> {
        self.validate_docking()?;
        self.validate_movable_source(source)
    }

    pub(super) fn validate_movable_source(
        &self,
        source: DragSource,
    ) -> Result<SurfaceId, DockError> {
        let surface = self.drag_source_surface(source)?;
        if !crate::interaction::can_move_source(&self.tree, &self.policy, source) {
            return Err(DockError::PolicyRejected("item is not draggable"));
        }
        Ok(surface)
    }

    /// Expands a structurally valid source without requiring permission to drag it.
    pub fn items_in_drag_source(&self, source: DragSource) -> Result<Vec<ItemId>, DockError> {
        self.drag_source_surface(source)?;
        Ok(collect_source_items(&self.tree, source))
    }

    /// Validates source structure and resolves its persistent surface independently of permissions.
    pub fn drag_source_surface(&self, source: DragSource) -> Result<SurfaceId, DockError> {
        let surface = match source {
            DragSource::Pane(node) => {
                if !matches!(
                    self.tree.nodes.get(&node).map(|n| &n.kind),
                    Some(NodeKind::Pane { .. })
                ) {
                    return Err(DockError::UnknownNode(node));
                }
                self.surface_of_node(node)?
            }
            DragSource::Tab { tabs, key } => {
                let Some(NodeKind::Tabs { children, .. }) =
                    self.tree.nodes.get(&tabs).map(|n| &n.kind)
                else {
                    return Err(DockError::UnknownNode(tabs));
                };
                if !children.iter().any(|entry| entry.key == key) {
                    return Err(DockError::InvalidLayout("dragged tab key not in container"));
                }
                self.surface_of_node(tabs)?
            }
            DragSource::Tabs(node) => {
                if !matches!(
                    self.tree.nodes.get(&node).map(|n| &n.kind),
                    Some(NodeKind::Tabs { .. })
                ) {
                    return Err(DockError::UnknownNode(node));
                }
                self.surface_of_node(node)?
            }
            DragSource::Root(root) => self
                .tree
                .surfaces
                .values()
                .find(|s| WorkspaceTree::surface_roots(s).any(|id| id == root))
                .map(|s| s.id)
                .ok_or(DockError::UnknownRoot(root))?,
            DragSource::Floating(floating) => self
                .tree
                .surfaces
                .values()
                .find(|s| s.contained.iter().any(|f| f.id == floating))
                .map(|s| s.id)
                .ok_or(DockError::UnknownFloating(floating))?,
        };
        self.tree.persistent_surface(surface)?;
        Ok(surface)
    }

    pub(super) fn detach_drag_source_from(
        tree: &mut WorkspaceTree,
        source: DragSource,
    ) -> Result<(NodeId, Option<String>), DockError> {
        match source {
            DragSource::Pane(node) | DragSource::Tabs(node) => {
                if !tree.nodes.contains_key(&node) {
                    return Err(DockError::UnknownNode(node));
                }
                tree.detach_node_from_parent(node)?;
                Ok((node, None))
            }
            DragSource::Tab {
                key: key @ crate::TabKey::Layout(_),
                ..
            } => {
                let (sub, title) = tree.detach_tab_key(key)?;
                let wrapper = tree.wrap_tab(crate::TabKey::Layout(sub), title.clone())?;
                Ok((wrapper, title))
            }
            DragSource::Tab { key, .. } => tree.detach_tab_key(key),
            DragSource::Root(root_id) => {
                let root = tree
                    .roots
                    .get(&root_id)
                    .ok_or(DockError::UnknownRoot(root_id))?;
                let node = root.node;
                let title = tree.layout_title_for_root_payload(node, root.title.clone());
                tree.detach_node_from_parent(node)?;
                Ok((node, title))
            }
            DragSource::Floating(fid) => {
                let root_id = tree
                    .surfaces
                    .values()
                    .flat_map(|s| s.contained.iter())
                    .find(|f| f.id == fid)
                    .map(|f| f.root)
                    .ok_or(DockError::UnknownFloating(fid))?;
                let root = tree
                    .roots
                    .get(&root_id)
                    .ok_or(DockError::UnknownRoot(root_id))?;
                let node = root.node;
                let title = tree.layout_title_for_root_payload(node, root.title.clone());
                tree.detach_node_from_parent(node)?;
                Ok((node, title))
            }
        }
    }
}

/// Static, core-solved drag geometry borrowed for a sequence of pointer samples.
pub struct StaticDragFrame<'a> {
    workspace: &'a mut Dockspace,
    metrics: crate::layout::CachedMetrics<'a>,
    layout: &'a SurfaceLayout,
    heights: &'a [(FloatingId, f64)],
}

impl StaticDragFrame<'_> {
    /// Immutable snapshot used for targeting throughout this borrow.
    pub fn layout(&self) -> &SurfaceLayout {
        self.layout
    }

    /// Updates the live gesture without solving again. Local observations must match this frame.
    pub fn update_drag(
        &mut self,
        update: &DragUpdate,
        restrictions: crate::DragRestrictions,
    ) -> Result<DragStatus, DockError> {
        self.workspace.update_prepared(
            update,
            &self.metrics,
            restrictions,
            Some((self.layout, self.heights)),
        )
    }
}

impl Dockspace {
    /// Freezes static geometry and untruncated title heights while retaining exclusive gesture access.
    pub fn prepare_static_drag_frame<'a>(
        &'a mut self,
        surface: SurfaceId,
        bounds: LogicalRect,
        direction: LayoutDirection,
        metrics: &'a dyn LayoutMetrics,
        buffers: &'a mut crate::SolveBuffers,
    ) -> Result<StaticDragFrame<'a>, DockError> {
        self.solve_into(surface, bounds, direction, metrics, buffers)?;
        Ok(StaticDragFrame {
            workspace: self,
            metrics: buffers.cache.resume(metrics),
            layout: buffers.output.as_ref().unwrap(),
            heights: &buffers.heights,
        })
    }

    fn is_active_group(&self, surface: SurfaceId, node: NodeId) -> bool {
        let Some(s) = self.tree.surfaces.get(&surface) else {
            return false;
        };
        if self.selected_tab(node).is_none() {
            return false;
        }
        let mut current = node;
        loop {
            if s.zoomed == Some(ZoomTarget::Node(current)) {
                return true;
            }
            let Some(parent) = self.tree.parent_node(current) else {
                break;
            };
            if self.has_tabs(parent)
                && self.selected_tab(parent) != Some(crate::TabKey::Layout(current))
            {
                return false;
            }
            current = parent;
        }
        let Some((owner, root)) = self.node_location(current) else {
            return false;
        };
        owner == surface
            && match s.zoomed {
                Some(ZoomTarget::Root(id)) => root == id,
                Some(_) => false,
                None => !s.edge_docks.values().any(|d| d.root == root && !d.open),
            }
    }
}
