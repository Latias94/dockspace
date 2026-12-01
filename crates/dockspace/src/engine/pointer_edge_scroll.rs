//! Bounded stationary tab-strip scrolling owned by the active drag.

use super::*;
use crate::presentation::manifest::{
    TabStripControlMetrics, TabStripControlPlacement, TabStripKey,
};

const ARROW_ENTRY_STRENGTH: f64 = 0.5;

#[derive(PartialEq)]
struct EdgeScrollTarget<'plan> {
    bar: &'plan TabBarRecord,
    direction: TabStripEdgeDirection,
    strength: f64,
}

impl DockEngine {
    pub(crate) fn pointer_continuation_awaits_presentation(&self, surface: SurfaceId) -> bool {
        let InteractionStatus::Dragging { session } = self.interaction.status() else {
            return false;
        };
        let Ok(drag) = self.interaction.active_drag(session) else {
            return false;
        };
        let Some(DragTimedContinuation::TabStripEdgeScroll(pending)) = drag.timed.as_ref() else {
            return false;
        };
        self.interaction.docking_enabled()
            && pending.key.surface() == surface
            && pending.workspace == self.version
            && self.pointer_provider() == Some(drag.owner.lease())
            && self.pointer_continuation_source_is_current(drag.owner)
            && self.stationary_surface_is_reachable(drag.owner, surface)
            && self
                .scene()
                .ready_candidate(surface)
                .is_some_and(|candidate| candidate.output_ticket() == pending.output)
            && !self.edge_scroll_continuation_is_current(pending)
    }

    fn tab_strip_edge_scroll_target<'snapshot>(
        &self,
        receipt: &ValidatedPointerReceiverReceipt,
        snapshot: &'snapshot JournalPresentationSnapshot,
    ) -> Option<(
        &'snapshot JournalSurfacePresentation,
        LogicalPoint,
        EdgeScrollTarget<'snapshot>,
    )> {
        let (presentation, point) = self.stationary_hover_presentation(receipt, snapshot)?;
        let target = self.tab_strip_edge_scroll_target_at(
            presentation.plan(),
            presentation.hit_manifest(),
            point,
        )?;
        Some((presentation, point, target))
    }

    fn tab_strip_edge_scroll_target_at<'plan>(
        &self,
        plan: &'plan PresentationPlan,
        hit_manifest: &crate::presentation::hit::PresentationHitManifest,
        point: LogicalPoint,
    ) -> Option<EdgeScrollTarget<'plan>> {
        let config = &self.presentation_authority.presentation_config;
        config.tab_strip_edge_scroll_interval()?;
        let edge_band = config.tab_strip_edge_scroll_band();
        if edge_band <= 0.0
            || self
                .presentation_authority
                .tab_strip_states
                .active_menu()
                .is_some()
        {
            return None;
        }
        let resolve = |lane| {
            hit_manifest
                .resolve_exclusive(lane, point)
                .ok()
                .map(|winner| winner.map(|winner| winner.id().kind()))
        };
        let click = resolve(PresentationPointerLane::Click)?;
        let drag = resolve(PresentationPointerLane::Drag)?;
        let scroll = resolve(PresentationPointerLane::Scroll)?;
        // A reserved arrow may be outside the wheel lane. Require it to win both
        // button lanes in the exact presentation before treating it as a strip edge.
        let arrow = match click {
            Some(PresentationHitRegionKind::TabStripControl(control)) if click == drag => {
                match control {
                    TabStripControlId::ScrollBackward(_) => {
                        Some((control, TabStripEdgeDirection::Backward))
                    }
                    TabStripControlId::ScrollForward(_) => {
                        Some((control, TabStripEdgeDirection::Forward))
                    }
                    _ => None,
                }
            }
            _ => None,
        };
        let bar = match (arrow, scroll) {
            (Some((control, _)), _) => control.bar(),
            (None, Some(PresentationHitRegionKind::TabStripScroll(bar))) => bar,
            _ => return None,
        };
        if ![click, drag, scroll].into_iter().all(|winner| {
            winner.is_none_or(|winner| match winner {
                PresentationHitRegionKind::TabStripControl(control) => {
                    arrow.is_some_and(|(owner, _)| owner == control)
                }
                PresentationHitRegionKind::TabStripScroll(owner) => owner == bar,
                PresentationHitRegionKind::TabBody(tab) => {
                    tab.root == bar.root && tab.tabs == bar.tabs
                }
                PresentationHitRegionKind::TabGroupDrag { bar: owner, .. } => owner == bar,
                PresentationHitRegionKind::PaneBody(pane) => {
                    pane.root == bar.root
                        && plan
                            .pane_records()
                            .iter()
                            .find(|record| record.id() == pane)
                            .is_some_and(|record| record.containing_tab_bar() == Some(bar))
                }
                PresentationHitRegionKind::ContainedFrameBlocker(floating) => plan
                    .contained_record(floating)
                    .is_some_and(|contained| contained.root() == bar.root),
                _ => false,
            })
        }) {
            return None;
        }
        let key = TabStripStateKey::new(plan.surface(), bar);
        if self.tab_strip_has_manual_scroll_owner(key) {
            return None;
        }
        let record = plan
            .tab_bar_records()
            .iter()
            .find(|record| *record.id() == bar)?;
        if record.interaction() != TabBarInteraction::Enabled {
            return None;
        }
        let metrics = plan
            .layout_facts()?
            .tab_strip(TabStripKey::new(plan.surface(), bar))?
            .controls();
        let (direction, strength) = if let Some((control, direction)) = arrow {
            (
                direction,
                edge_arrow_strength(plan, metrics?, control, point)?,
            )
        } else {
            edge_content_target(plan, record, metrics, edge_band, point)?
        };
        let can_scroll = match direction {
            TabStripEdgeDirection::Backward => record.scroll_offset() > 0.0,
            TabStripEdgeDirection::Forward => {
                record.scroll_offset() < record.maximum_scroll_offset()
            }
        };
        can_scroll.then_some(EdgeScrollTarget {
            bar: record,
            direction,
            strength,
        })
    }

    /// Rebinds unchanged stationary work after a local strip-state recompile.
    /// The successor remains unexecutable until its exact output is Presented.
    pub(super) fn rebind_edge_scroll_after_local_recompile(
        &mut self,
        cause: ReductionCause,
        surfaces: &BTreeSet<SurfaceId>,
    ) -> Result<(), EngineError> {
        let InteractionStatus::Dragging { session } = self.interaction.status() else {
            return Ok(());
        };
        let drag = self
            .interaction
            .active_drag(session)
            .map_err(|error| edge_scroll_invariant(cause, format!("{error:?}")))?;
        let Some(DragTimedContinuation::TabStripEdgeScroll(pending)) = drag.timed.as_ref() else {
            return Ok(());
        };
        if !surfaces.contains(&pending.key.surface()) {
            return Ok(());
        }
        let owner = drag.owner;
        let source_current = self.presentation_authority_is_current(drag.presentation)
            || drag.continuation.as_ref().is_some_and(|continuation| {
                self.scene_gesture_continuation_is_current(continuation)
            });
        let output = (self.interaction.docking_enabled()
            && source_current
            && self.pointer_continuation_source_is_current(owner)
            && self.stationary_surface_is_reachable(owner, pending.key.surface())
            && pending.request.token.owner == owner.stream()
            && pending.request.token.session == PointerContinuationSession::Drag(session))
        .then(|| self.rebound_edge_scroll_output(pending))
        .flatten();
        let Some(output) = output else {
            self.clear_drag_continuation(session);
            return Ok(());
        };
        if output == pending.output {
            return Ok(());
        }
        let deadline = pending.request.token.deadline;
        let token = self
            .interaction
            .mint_continuation(owner, PointerContinuationSession::Drag(session), deadline)
            .map_err(|error| edge_scroll_invariant(cause, error))?;
        let drag = self
            .interaction
            .active_drag_mut(session)
            .map_err(|error| edge_scroll_invariant(cause, format!("{error:?}")))?;
        let Some(DragTimedContinuation::TabStripEdgeScroll(pending)) = drag.timed.as_mut() else {
            return Err(edge_scroll_invariant(
                cause,
                "rebound edge scroll lost its pending state",
            ));
        };
        pending.output = output;
        pending.request.token = token;
        Ok(())
    }

    fn rebound_edge_scroll_output(
        &self,
        pending: &TabStripEdgeScrollState,
    ) -> Option<crate::presentation::observation::SurfacePresentationOutputTicket> {
        let surface = pending.key.surface();
        if pending.workspace != self.version || pending.request.surface != surface {
            return None;
        }
        let ready = self.scene().surface(surface)?.ready()?;
        let candidate = ready.candidate();
        let previous = if candidate.output_ticket() == pending.output {
            candidate
        } else {
            ready
                .paint_fallback()
                .filter(|previous| previous.output_ticket() == pending.output)?
        };
        let (stream, _, endpoint) = self
            .presentation_authority
            .presentation
            .active_surface_scope(surface)?;
        if stream != pending.authority.stream()
            || endpoint != pending.authority.endpoint()
            || presentation_endpoint_from_capture(candidate.coordinate_capture()) != endpoint
            || candidate.coordinate_capture().authority_generation()
                != pending.authority.coordinate_generation()
            || !candidate
                .coordinate_capture()
                .same_projection_authority(previous.coordinate_capture())
            || !Self::coordinate_capture_matches_current(
                candidate.coordinate_capture(),
                self.viewport.viewport(surface),
                self.viewport.surface_coordinate_authority(surface),
            )
            || previous.stamp().requirement() != candidate.stamp().requirement()
            || previous.plan().bounds() != candidate.plan().bounds()
            || previous.plan().popup() != candidate.plan().popup()
        {
            return None;
        }
        let before = self.tab_strip_edge_scroll_target_at(
            previous.plan(),
            previous.hit_manifest(),
            pending.request.point,
        )?;
        let after = self.tab_strip_edge_scroll_target_at(
            candidate.plan(),
            candidate.hit_manifest(),
            pending.request.point,
        )?;
        // Compare only the affected strip's actual records. A sibling's changed
        // offset must not revoke the stationary point on this unchanged strip.
        if *before.bar.id() != pending.key.bar()
            || before.bar.viewport() != pending.viewport
            || before.bar.scroll_offset() != pending.offset
            || before.bar.maximum_scroll_offset() != pending.maximum
            || before.direction != pending.direction
            || before != after
            || !previous
                .plan()
                .tab_strip_control_records()
                .iter()
                .filter(|control| control.id().bar() == pending.key.bar())
                .eq(candidate
                    .plan()
                    .tab_strip_control_records()
                    .iter()
                    .filter(|control| control.id().bar() == pending.key.bar()))
        {
            return None;
        }
        Some(candidate.output_ticket())
    }

    pub(super) fn edge_scroll_continuation_is_current(
        &self,
        pending: &TabStripEdgeScrollState,
    ) -> bool {
        if !self.interaction.docking_enabled() {
            return false;
        }
        let Some(current) = self.interaction_projection(pending.key.surface()) else {
            return false;
        };
        let authority = current.authority();
        pending.workspace == self.version
            && self
                .presentation_authority
                .tab_strip_states
                .active_menu()
                .is_none()
            && !self.tab_strip_has_manual_scroll_owner(pending.key)
            && authority.stream() == pending.authority.stream()
            && authority.endpoint() == pending.authority.endpoint()
            && authority.coordinate_generation() == pending.authority.coordinate_generation()
            && authority.matches_output(pending.output)
            && current.plan().tab_bar_records().iter().any(|bar| {
                *bar.id() == pending.key.bar()
                    && bar.viewport() == pending.viewport
                    && bar.scroll_offset() == pending.offset
                    && bar.maximum_scroll_offset() == pending.maximum
                    && bar.interaction() == TabBarInteraction::Enabled
            })
    }

    pub(super) fn advance_tab_strip_edge_scroll(
        &mut self,
        cause: ReductionCause,
        owner: GestureOwner,
        session: crate::interaction::DragSessionId,
        edge: &PointerEdge,
        receipt: &ValidatedPointerReceiverReceipt,
        snapshot: &JournalPresentationSnapshot,
    ) -> Result<bool, EngineError> {
        if !self.interaction.docking_enabled() {
            return Ok(false);
        }
        let Some(now) = edge
            .metadata()
            .observed_at()
            .filter(|_| self.stationary_edge_has_authority(owner, edge))
        else {
            return Ok(false);
        };
        let Some((presentation, point, target)) =
            self.tab_strip_edge_scroll_target(receipt, snapshot)
        else {
            return Ok(false);
        };
        let EdgeScrollTarget { bar, direction, .. } = target;
        let authority = presentation.authority();
        let key = TabStripStateKey::new(presentation.surface(), *bar.id());
        let previous =
            self.interaction
                .active_drag(session)
                .ok()
                .and_then(|drag| match drag.timed.as_ref() {
                    Some(DragTimedContinuation::TabStripEdgeScroll(state))
                        if state.workspace == self.version
                            && state.key == key
                            && state.direction == direction
                            && state.output == authority.ticket()
                            && state.authority.stream() == authority.stream() =>
                    {
                        Some(state.started_at)
                    }
                    _ => None,
                });
        let started_at = previous.unwrap_or(now);
        let Some(deadline) = self
            .presentation_authority
            .presentation_config
            .tab_strip_edge_scroll_interval()
            .and_then(|interval| started_at.checked_add(interval))
        else {
            return Ok(false);
        };
        let token = self
            .interaction
            .mint_continuation(owner, PointerContinuationSession::Drag(session), deadline)
            .map_err(|source| edge_scroll_invariant(cause, source))?;
        self.interaction
            .active_drag_mut(session)
            .map_err(|error| edge_scroll_invariant(cause, format!("{error:?}")))?
            .timed = Some(DragTimedContinuation::TabStripEdgeScroll(
            TabStripEdgeScrollState {
                request: PointerContinuationRequest {
                    token,
                    surface: key.surface(),
                    point,
                },
                authority,
                output: authority.ticket(),
                workspace: self.version,
                key,
                direction,
                viewport: bar.viewport(),
                offset: bar.scroll_offset(),
                maximum: bar.maximum_scroll_offset(),
                started_at,
            },
        ));
        Ok(true)
    }

    pub(super) fn reduce_tab_strip_edge_scroll(
        &mut self,
        cause: ReductionCause,
        owner: GestureOwner,
        session: crate::interaction::DragSessionId,
        pending: TabStripEdgeScrollState,
        edge: &PointerEdge,
        receipt: &ValidatedPointerReceiverReceipt,
        snapshot: &JournalPresentationSnapshot,
        interaction_events: &mut Vec<InteractionEvent>,
    ) -> Result<Vec<InteractionOutcome>, EngineError> {
        if !self.edge_scroll_continuation_is_current(&pending) {
            self.clear_drag_continuation(session);
            return Ok(Vec::new());
        }
        let Some((presentation, point, target)) =
            self.tab_strip_edge_scroll_target(receipt, snapshot)
        else {
            self.clear_drag_continuation(session);
            return Ok(Vec::new());
        };
        let EdgeScrollTarget {
            bar,
            direction,
            strength,
        } = target;
        if point != pending.request.point
            || *bar.id() != pending.key.bar()
            || presentation.surface() != pending.key.surface()
            || direction != pending.direction
        {
            self.clear_drag_continuation(session);
            return Ok(Vec::new());
        }
        let Some(now) = edge
            .metadata()
            .observed_at()
            .filter(|now| *now >= pending.request.token.deadline)
        else {
            return Ok(Vec::new());
        };
        if presentation.plan().layout_facts().is_none() {
            self.clear_drag_continuation(session);
            return Ok(Vec::new());
        }
        let step = self
            .presentation_authority
            .presentation_config
            .tab_strip_scroll_line_extent()
            * strength;
        let delta = match direction {
            TabStripEdgeDirection::Backward => -step,
            TabStripEdgeDirection::Forward => step,
        };
        let offset = (bar.scroll_offset() + delta).clamp(0.0, bar.maximum_scroll_offset());
        if offset == bar.scroll_offset() {
            self.clear_drag_continuation(session);
            return Ok(Vec::new());
        }
        let preview_was_present = self
            .interaction
            .active_drag(session)
            .is_ok_and(|drag| drag.preview().is_some());
        self.clear_drag_continuation(session);
        let outcome = self.commit_tab_strip_scroll(cause, pending.key, offset)?;
        if preview_was_present {
            interaction_events.push(InteractionEvent::new_caused(
                cause,
                self.version,
                InteractionEventKind::PreviewCleared { session },
            ));
        }
        let candidate = self
            .scene()
            .ready_candidate(pending.key.surface())
            .ok_or_else(|| edge_scroll_invariant(cause, "edge scroll lost its ready candidate"))?;
        let next =
            self.tab_strip_edge_scroll_target_at(candidate.plan(), candidate.hit_manifest(), point);
        if let Some(next) =
            next.filter(|next| *next.bar.id() == pending.key.bar() && next.direction == direction)
            && let Some(deadline) = self
                .presentation_authority
                .presentation_config
                .tab_strip_edge_scroll_interval()
                .and_then(|interval| now.checked_add(interval))
        {
            let output = candidate.output_ticket();
            let bar = next.bar;
            let viewport = bar.viewport();
            let offset = bar.scroll_offset();
            let maximum = bar.maximum_scroll_offset();
            let token = self
                .interaction
                .mint_continuation(owner, PointerContinuationSession::Drag(session), deadline)
                .map_err(|error| edge_scroll_invariant(cause, error))?;
            self.interaction
                .active_drag_mut(session)
                .map_err(|error| edge_scroll_invariant(cause, format!("{error:?}")))?
                .timed = Some(DragTimedContinuation::TabStripEdgeScroll(
                TabStripEdgeScrollState {
                    request: PointerContinuationRequest {
                        token,
                        ..pending.request
                    },
                    output,
                    viewport,
                    offset,
                    maximum,
                    started_at: now,
                    ..pending
                },
            ));
        }
        Ok(vec![outcome])
    }
}

fn edge_scroll_invariant(cause: ReductionCause, detail: impl std::fmt::Display) -> EngineError {
    EngineError::PointerInteractionInvariant {
        cause,
        detail: detail.to_string(),
    }
}

fn edge_arrow_strength(
    plan: &PresentationPlan,
    metrics: TabStripControlMetrics,
    id: TabStripControlId,
    point: LogicalPoint,
) -> Option<f64> {
    let arrow = plan
        .tab_strip_control_records()
        .iter()
        .find(|control| control.id() == id && control.enabled())?;
    let hit = arrow.hit().rect();
    let depth =
        match control_placement(metrics, id)? {
            TabStripControlPlacement::ReservedLeading
            | TabStripControlPlacement::OverlayLeading => hit.max().x() - point.x(),
            TabStripControlPlacement::ReservedTrailing
            | TabStripControlPlacement::OverlayTrailing => point.x() - hit.x(),
        };
    let progress = (depth / hit.width()).clamp(0.0, 1.0);
    Some(progress.mul_add(1.0 - ARROW_ENTRY_STRENGTH, ARROW_ENTRY_STRENGTH))
}

fn edge_content_target(
    plan: &PresentationPlan,
    bar: &TabBarRecord,
    metrics: Option<TabStripControlMetrics>,
    edge_band: f64,
    point: LogicalPoint,
) -> Option<(TabStripEdgeDirection, f64)> {
    let viewport = edge_content_viewport(plan, bar, metrics)?;
    let band = edge_band.min(viewport.width() * 0.5);
    if band <= 0.0 || !viewport.contains(point) {
        return None;
    }
    let left = point.x() - viewport.x();
    let right = viewport.max().x() - point.x();
    let (direction, distance, arrow, placement) = if left <= band && left < right {
        (
            TabStripEdgeDirection::Backward,
            left,
            TabStripControlId::ScrollBackward(*bar.id()),
            TabStripControlPlacement::ReservedLeading,
        )
    } else if right <= band && right <= left {
        (
            TabStripEdgeDirection::Forward,
            right,
            TabStripControlId::ScrollForward(*bar.id()),
            TabStripControlPlacement::ReservedTrailing,
        )
    } else {
        return None;
    };
    let touches_arrow = metrics.and_then(|metrics| control_placement(metrics, arrow))
        == Some(placement)
        && plan.tab_strip_control_records().iter().any(|control| {
            control.id() == arrow && {
                let hit = control.hit().rect();
                match direction {
                    TabStripEdgeDirection::Backward => hit.max().x() == viewport.x(),
                    TabStripEdgeDirection::Forward => hit.x() == viewport.max().x(),
                }
            }
        });
    // Meet a reserved arrow at half a step. Keep the full configured content
    // step for strips without an adjacent reserved arrow, including legacy overlays.
    let strength = if touches_arrow {
        (2.0 - distance / band) * (ARROW_ENTRY_STRENGTH * 0.5)
    } else {
        1.0
    };
    Some((direction, strength))
}

fn control_placement(
    metrics: TabStripControlMetrics,
    id: TabStripControlId,
) -> Option<TabStripControlPlacement> {
    let metric = match id {
        TabStripControlId::ScrollBackward(_) => metrics.scroll_backward(),
        TabStripControlId::ScrollForward(_) => metrics.scroll_forward(),
        TabStripControlId::TabListMenu(_) => metrics.tab_list_menu(),
        TabStripControlId::RevealTabBar(_) => None,
    }?;
    Some(metric.placement())
}

fn edge_content_viewport(
    plan: &PresentationPlan,
    bar: &TabBarRecord,
    metrics: Option<TabStripControlMetrics>,
) -> Option<LogicalRect> {
    let viewport = bar.viewport();
    let mut left = viewport.x();
    let mut right = viewport.max().x();
    for control in plan
        .tab_strip_control_records()
        .iter()
        .filter(|control| control.id().bar() == *bar.id())
    {
        let hit = control.hit().rect();
        if hit.max().x() <= left
            || hit.x() >= right
            || hit.max().y() <= viewport.y()
            || hit.y() >= viewport.max().y()
        {
            continue;
        }
        match control_placement(metrics?, control.id())? {
            TabStripControlPlacement::OverlayLeading => left = left.max(hit.max().x()),
            TabStripControlPlacement::OverlayTrailing => right = right.min(hit.x()),
            TabStripControlPlacement::ReservedLeading
            | TabStripControlPlacement::ReservedTrailing => {}
        }
    }
    (right > left)
        .then(|| LogicalRect::new(left, viewport.y(), right - left, viewport.height()).ok())
        .flatten()
}
