//! Narrow, measurement-based validation of deferred releases. Unrelated revisions are harmless.
use crate::session::{CoreBinding, SessionStamp, SurfaceInstance};
use dockspace::{
    Dockspace, DragHoverState, DragModifiers, DragSource, DragTarget, DragUpdate,
    ExternalDragPreview, ExternalDropTarget, LayoutDirection, LayoutMetrics, LogicalPoint,
    LogicalRect, LogicalSize, SolvedOverlay, SurfaceHitOwner, TabDropSlot, TabGapIdentity,
};
use std::num::NonZeroU64;

/// Host observations made in the destination's presented frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DropFrame<V = ()> {
    /// Destination session and window lifetime.
    pub stamp: SessionStamp,
    /// Opaque toolkit viewport identifier.
    pub viewport: V,
    /// Surface origin in viewport coordinates.
    pub origin: LogicalPoint,
    /// Current logical viewport size.
    pub size: LogicalSize,
    /// Pixels per logical point.
    pub scale: f64,
    /// Reject a sample consumed by an editor, popup or modal.
    pub blocked: bool,
    /// Set after scrolling until native hit slots have been measured again.
    pub needs_slot_resample: bool,
}

/// Identity at the other end of a cross-window drag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DragOrigin<V> {
    /// Source window lifetime.
    pub instance: SurfaceInstance,
    /// Source viewport, including any adapter-specific salt or epoch.
    pub viewport: V,
}

#[derive(Debug, PartialEq)]
struct Sample {
    bounds: LogicalRect,
    point: LogicalPoint,
    direction: LayoutDirection,
    modifiers: DragModifiers,
    slot: Option<TabDropSlot>,
}

impl Sample {
    fn read<V>(frame: &DropFrame<V>, update: &DragUpdate) -> Option<Self> {
        let surface = frame.stamp.instance.0;
        if frame.blocked
            || frame.needs_slot_resample
            || !frame.scale.is_finite()
            || frame.scale <= 0.0
            || update.over_own_chrome
            || update.surface != Some(surface)
            || update.tab_slot.is_some_and(|slot| slot.surface != surface)
        {
            return None;
        }
        Some(Self {
            bounds: update.surface_bounds?,
            point: update.local_pos?,
            direction: update.direction,
            modifiers: update.modifiers,
            slot: update.tab_slot,
        })
    }
}

#[derive(Debug)]
enum Mode<V> {
    External(ExternalDropTarget),
    Internal {
        origin: DragOrigin<V>,
        id: NonZeroU64,
        source: DragSource,
        target: DragTarget,
    },
}

/// Release-time snapshot. Use a freshly hit-tested local update in the destination pass.
#[derive(Debug)]
pub struct PendingDropGuard<V = ()> {
    binding: CoreBinding,
    frame: DropFrame<V>,
    sample: Sample,
    mode: Mode<V>,
    owner: Option<SurfaceHitOwner>,
    preview: Option<LogicalRect>,
    floating: Option<LogicalRect>,
    gap: Option<TabGapIdentity>,
}

impl<V: PartialEq> PendingDropGuard<V> {
    fn capture(
        core: &Dockspace,
        frame: DropFrame<V>,
        update: &DragUpdate,
        mode: Mode<V>,
        overlay: &SolvedOverlay,
    ) -> Option<Self> {
        let sample = Sample::read(&frame, update)?;
        if !overlay.drop_allowed || overlay.is_external_drag != matches!(mode, Mode::External(_)) {
            return None;
        }
        let gap = match overlay.tab_gap.as_ref() {
            Some(g) => {
                let slot = sample.slot?;
                if (slot.tabs_node, slot.index) != (g.tabs_node, g.index) {
                    return None;
                }
                Some(core.capture_tab_gap_identity(g.tabs_node, g.index, g.header_bounds)?)
            }
            None => None,
        };
        let expected = match mode {
            Mode::External(t) => t.tab_index.zip(t.node).map(|(i, n)| (n, i)),
            Mode::Internal {
                target:
                    DragTarget::TabGap {
                        tabs_node, index, ..
                    },
                ..
            } => Some((tabs_node, index)),
            Mode::Internal { .. } => None,
        };
        if expected != gap.as_ref().map(|g| (g.tabs, g.index)) {
            return None;
        }
        Some(Self {
            binding: CoreBinding::capture(core),
            frame,
            sample,
            mode,
            owner: overlay.target_owner,
            preview: overlay.drop_preview,
            floating: overlay.floating_preview,
            gap,
        })
    }

    /// Bind an accepted external data preview to its presented geometry.
    pub fn external(
        core: &Dockspace,
        frame: DropFrame<V>,
        update: &DragUpdate,
        preview: &ExternalDragPreview,
    ) -> Option<Self> {
        let target = preview.target?;
        if target.surface != frame.stamp.instance.0 {
            return None;
        }
        Self::capture(
            core,
            frame,
            update,
            Mode::External(target),
            &preview.overlay,
        )
    }

    fn current(&self, core: &Dockspace, frame: &DropFrame<V>, update: &DragUpdate) -> bool {
        self.binding == CoreBinding::capture(core)
            && self.frame == *frame
            && Sample::read(frame, update).as_ref() == Some(&self.sample)
    }

    fn matches_overlay(&self, core: &Dockspace, overlay: &SolvedOverlay) -> bool {
        overlay.drop_allowed
            && self.owner == overlay.target_owner
            && self.preview == overlay.drop_preview
            && self.floating == overlay.floating_preview
            && match (&self.gap, &overlay.tab_gap) {
                (None, None) => true,
                (Some(g), Some(now)) => {
                    g.tabs == now.tabs_node
                        && g.index == now.index
                        && core.validate_tab_gap_identity(g, now.header_bounds)
                }
                _ => false,
            }
    }

    /// Remeasure without mutating dwell, motion, or the live drag.
    pub fn verify_external(
        &self,
        core: &Dockspace,
        frame: &DropFrame<V>,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
    ) -> Option<ExternalDropTarget> {
        let Mode::External(target) = self.mode else {
            return None;
        };
        if !self.current(core, frame, update) {
            return None;
        }
        let preview = core.resolve_external_drop(update, metrics).ok()?;
        (preview.target == Some(target) && self.matches_overlay(core, &preview.overlay))
            .then_some(target)
    }

    /// Bind the accepted internal release to a specific active drag, even across identical restarts.
    pub fn internal(
        core: &Dockspace,
        origin: DragOrigin<V>,
        frame: DropFrame<V>,
        update: &DragUpdate,
        target: DragTarget,
        overlay: &SolvedOverlay,
    ) -> Option<Self> {
        let source = core.active_drag_source()?;
        if core.drag_source_surface(source).ok()? != origin.instance.0
            || core.active_drag_hover_state() != Some(DragHoverState::Target)
        {
            return None;
        }
        Self::capture(
            core,
            frame,
            update,
            Mode::Internal {
                origin,
                id: core.active_drag_id()?,
                source,
                target,
            },
            overlay,
        )
    }

    /// A stale release must never cancel a replacement drag.
    pub fn matches_drag(&self, core: &Dockspace) -> bool {
        let Mode::Internal { id, source, .. } = self.mode else {
            return false;
        };
        self.binding == CoreBinding::capture(core)
            && core.active_drag_id() == Some(id)
            && core.active_drag_source() == Some(source)
    }

    /// Refresh targeting with current metrics. Commit only on success after modal arbitration.
    pub fn verify_internal(
        &self,
        core: &mut Dockspace,
        origin: &DragOrigin<V>,
        frame: &DropFrame<V>,
        update: &DragUpdate,
        metrics: &dyn LayoutMetrics,
    ) -> bool {
        let Mode::Internal {
            origin: stored,
            source,
            target,
            ..
        } = &self.mode
        else {
            return false;
        };
        if !self.matches_drag(core)
            || !self.current(core, frame, update)
            || origin != stored
            || core.drag_source_surface(*source).ok() != Some(origin.instance.0)
            || core.active_drag_hover_state() != Some(DragHoverState::Target)
        {
            return false;
        }
        core.update_drag(update, metrics)
            .is_ok_and(|s| s.hover_state == DragHoverState::Target && s.target == Some(*target))
            && core
                .solve(
                    frame.stamp.instance.0,
                    self.sample.bounds,
                    self.sample.direction,
                    metrics,
                )
                .ok()
                .and_then(|l| l.overlay)
                .is_some_and(|o| self.matches_overlay(core, &o))
    }
}
