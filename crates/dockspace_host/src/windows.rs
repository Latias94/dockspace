//! Window placement, exclusive preview ownership and model-based cache pruning.
use dockspace::{
    DockEffect, Dockspace, DragSource, ItemId, NodeId, PhysicalRect, SurfaceId, ViewportPlacement,
    ViewportWindowState,
};
use std::collections::BTreeMap;

/// One versioned OS placement request, including transient minimize intent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacementWrite {
    /// Desired normal bounds and durable state.
    pub placement: ViewportPlacement,
    /// Minimize without persisting minimized bounds.
    pub minimized: bool,
    revision: u64,
}

/// Synchronize one window. Ignore observations while an application write is outstanding.
#[derive(Debug, Default)]
pub struct PlacementSync {
    desired: Option<PlacementWrite>,
    applied: Option<PlacementWrite>,
    next_revision: u64,
    suppressed_baseline: Option<ViewportPlacement>,
}

impl PlacementSync {
    fn alloc_revision(&mut self) -> u64 {
        self.next_revision = self
            .next_revision
            .checked_add(1)
            .expect("placement revision exhausted");
        self.next_revision
    }

    /// Queue a desired placement. Identical requests are idempotent.
    pub fn request(&mut self, placement: ViewportPlacement, minimized: bool) {
        self.suppressed_baseline = None;
        if self
            .desired
            .is_some_and(|d| d.placement == placement && d.minimized == minimized)
        {
            return;
        }
        let revision = self.alloc_revision();
        self.desired = Some(PlacementWrite {
            placement,
            minimized,
            revision,
        });
    }

    /// Seeds both desired and applied state to a known placement without queuing a pending write.
    pub fn seed_applied(&mut self, placement: ViewportPlacement, minimized: bool) {
        self.suppressed_baseline = None;
        if self
            .desired
            .is_some_and(|d| d.placement == placement && d.minimized == minimized)
            && self.applied == self.desired
        {
            return;
        }
        let revision = self.alloc_revision();
        let write = PlacementWrite {
            placement,
            minimized,
            revision,
        };
        self.desired = Some(write);
        self.applied = Some(write);
    }

    /// Requests a presentation-only minimize/unminimize transition while keeping the current
    /// desired or applied normal bounds intact.
    pub fn request_minimized(&mut self, minimized: bool) {
        if let Some(current) = self.desired.or(self.applied) {
            self.request(current.placement, minimized);
        }
    }

    /// Whether a pending write changes bounds or window state compared to the last applied write
    /// (returns `false` when idle or when only `minimized` changed).
    #[must_use]
    pub fn bounds_changed_since_applied(&self) -> bool {
        let Some(pending) = self.pending() else {
            return false;
        };
        self.applied
            .is_none_or(|applied| applied.placement != pending.placement)
    }

    /// Clears desired and applied state for a reused surface whose layout now has no saved
    /// placement, optionally suppressing re-recording of unchanged `suppressed_baseline` on
    /// subsequent [`Self::observe`] calls until bounds or window state actually differ.
    pub fn clear_for_unplaced_surface(&mut self, suppressed_baseline: Option<ViewportPlacement>) {
        self.desired = None;
        self.applied = None;
        self.suppressed_baseline = suppressed_baseline;
    }

    /// Baseline currently suppressed after [`Self::clear_for_unplaced_surface`], if any.
    #[must_use]
    pub const fn suppressed_baseline(&self) -> Option<ViewportPlacement> {
        self.suppressed_baseline
    }

    /// Latest requested placement, even when applied.
    pub fn desired(&self) -> Option<PlacementWrite> {
        self.desired
    }

    /// Retry until acknowledged.
    pub fn pending(&self) -> Option<PlacementWrite> {
        self.desired.filter(|d| Some(*d) != self.applied)
    }

    /// Most recently acknowledged or observed placement.
    pub fn applied(&self) -> Option<PlacementWrite> {
        self.applied
    }

    /// Ignore stale acknowledgements and retain failed work for the next frame.
    pub fn acknowledge(&mut self, write: PlacementWrite, success: bool) {
        if success && self.desired == Some(write) {
            self.applied = Some(write);
        }
    }

    /// Returns only new durable observations suitable for recording in the model.
    pub fn observe(
        &mut self,
        mut sample: ViewportPlacement,
        minimized: bool,
    ) -> Option<ViewportPlacement> {
        if self.pending().is_some() {
            return None;
        }
        if let Some(baseline) = self.suppressed_baseline {
            if minimized {
                return None;
            }
            if sample.state == ViewportWindowState::Maximized {
                sample = ViewportPlacement {
                    state: sample.state,
                    ..baseline
                };
            }
            if sample == baseline {
                return None;
            }
            self.suppressed_baseline = None;
            self.seed_applied(sample, false);
            return Some(sample);
        }
        let previous = self.applied.map(|w| w.placement);
        if minimized {
            sample = previous?;
        } else if sample.state == ViewportWindowState::Maximized {
            sample = ViewportPlacement {
                state: sample.state,
                ..previous?
            };
        }
        self.request(sample, minimized);
        self.applied = self.desired;
        (Some(sample) != previous).then_some(sample)
    }
}

/// Desired or applied geometry and OS window flags for one provisional tear-off preview window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProvisionalTarget {
    /// Outer preview bounds in OS desktop coordinates.
    pub bounds: PhysicalRect,
    /// Whether the provisional preview window should be visible.
    pub visible: bool,
    /// Whether OS pointer hit-testing should pass through to windows underneath.
    pub passthrough: bool,
}

/// Lifecycle directive emitted by [`ProvisionalCoordinator`] after ingesting a core effect or
/// native apply outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProvisionalTransition {
    /// No corrective lifecycle action is required.
    Steady,
    /// Native update failed transiently; retry on the next tick/frame.
    Retry,
    /// Native configuration failed fatally; fail closed by retiring the provisional preview.
    FailClosed,
    /// Preview became hidden or closed; release any exclusive live preview lease if held.
    ReleasePreviewIfHidden,
}

/// Coordinates desired vs applied state for a single transient provisional tear-off window.
///
/// When [`Self::is_native_managed`] is `true`, [`Self::is_effectively_visible`] remains `false`
/// until native configuration (including passthrough) succeeds, guaranteeing fail-closed live
/// tear-off previews.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ProvisionalCoordinator {
    surface: SurfaceId,
    desired: ProvisionalTarget,
    applied: Option<ProvisionalTarget>,
    native_managed: bool,
    configured: bool,
    failed_closed: bool,
}

impl ProvisionalCoordinator {
    /// Starts tracking a newly created provisional preview surface (`visible = true`, `passthrough = true`).
    #[must_use]
    pub const fn new(surface: SurfaceId, initial_bounds: PhysicalRect) -> Self {
        Self {
            surface,
            desired: ProvisionalTarget {
                bounds: initial_bounds,
                visible: true,
                passthrough: true,
            },
            applied: None,
            native_managed: false,
            configured: false,
            failed_closed: false,
        }
    }

    /// Surface identifier owned by this provisional coordinator.
    #[must_use]
    pub const fn surface(&self) -> SurfaceId {
        self.surface
    }

    /// Latest desired geometry and visibility flags.
    #[must_use]
    pub const fn desired(&self) -> ProvisionalTarget {
        self.desired
    }

    /// Most recently confirmed target applied to the OS window, if any.
    #[must_use]
    pub const fn applied(&self) -> Option<ProvisionalTarget> {
        self.applied
    }

    /// Whether the provisional window is managed by native OS window APIs (requiring confirmed
    /// passthrough configuration before becoming effectively visible).
    #[must_use]
    pub const fn is_native_managed(&self) -> bool {
        self.native_managed
    }

    /// Switches between native-managed and toolkit-managed provisional window handling.
    ///
    /// Changing modes clears the previously applied snapshot so the new backend reapplies the
    /// full desired state.
    pub fn set_native_managed(&mut self, native_managed: bool) {
        if self.native_managed != native_managed {
            self.native_managed = native_managed;
            self.applied = None;
            self.configured = false;
        }
    }

    /// Updates desired state from a core [`DockEffect`]. Effects targeting other surfaces are
    /// ignored and yield [`ProvisionalTransition::Steady`].
    pub fn apply_effect(&mut self, effect: &DockEffect) -> ProvisionalTransition {
        if let DockEffect::CreateProvisionalSurface {
            surface, bounds, ..
        } = *effect
            && surface == self.surface
        {
            self.desired = ProvisionalTarget {
                bounds,
                visible: true,
                passthrough: true,
            };
            self.applied = None;
            self.configured = false;
            self.failed_closed = false;
            return ProvisionalTransition::Steady;
        }
        if self.failed_closed {
            return match *effect {
                DockEffect::CloseSurface { surface }
                | DockEffect::SetSurfaceVisible {
                    surface,
                    visible: false,
                } if surface == self.surface => {
                    self.desired.visible = false;
                    ProvisionalTransition::ReleasePreviewIfHidden
                }
                _ => ProvisionalTransition::Steady,
            };
        }
        match *effect {
            DockEffect::MoveSurface { surface, bounds } if surface == self.surface => {
                self.desired.bounds = bounds;
                ProvisionalTransition::Steady
            }
            DockEffect::SetSurfaceVisible { surface, visible } if surface == self.surface => {
                self.desired.visible = visible;
                if visible {
                    ProvisionalTransition::Steady
                } else {
                    ProvisionalTransition::ReleasePreviewIfHidden
                }
            }
            DockEffect::SetSurfacePassthrough {
                surface,
                passthrough,
            } if surface == self.surface => {
                self.desired.passthrough = passthrough;
                ProvisionalTransition::Steady
            }
            DockEffect::CloseSurface { surface } if surface == self.surface => {
                self.desired.visible = false;
                ProvisionalTransition::ReleasePreviewIfHidden
            }
            _ => ProvisionalTransition::Steady,
        }
    }

    /// Returns the desired target whenever it has not yet been confirmed applied (or native
    /// configuration is not yet confirmed).
    #[must_use]
    pub fn pending_target(&self) -> Option<ProvisionalTarget> {
        if self.failed_closed {
            return None;
        }
        let needs_apply =
            self.applied != Some(self.desired) || (self.native_managed && !self.configured);
        needs_apply.then_some(self.desired)
    }

    /// Records the outcome of attempting to apply `target` to the underlying window backend.
    pub fn record_apply_result(
        &mut self,
        target: ProvisionalTarget,
        succeeded: bool,
        fatal: bool,
    ) -> ProvisionalTransition {
        if self.failed_closed {
            return ProvisionalTransition::FailClosed;
        }
        if succeeded {
            self.applied = Some(target);
            self.configured = true;
            ProvisionalTransition::Steady
        } else {
            self.applied = None;
            self.configured = false;
            if fatal {
                self.failed_closed = true;
                self.desired.visible = false;
                ProvisionalTransition::FailClosed
            } else {
                ProvisionalTransition::Retry
            }
        }
    }

    /// Whether the provisional preview window should currently render/present content.
    ///
    /// Native-managed previews remain hidden (`false`) until native configuration succeeds and
    /// visibility (plus requested passthrough) is applied; toolkit-managed previews mirror
    /// `desired().visible`. A latched fatal failure always reports `false`.
    #[must_use]
    pub fn is_effectively_visible(&self) -> bool {
        if self.failed_closed {
            return false;
        }
        if self.native_managed {
            self.desired.visible
                && self.configured
                && self.applied.is_some_and(|applied| {
                    applied.visible && (!self.desired.passthrough || applied.passthrough)
                })
        } else {
            self.desired.visible
        }
    }
}

/// Source treatment for a custom (non-live) preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomPreviewPolicy {
    /// Remove the original panel while showing a custom preview.
    UnmountSource,
    /// Keep rendering the original panel.
    KeepSource,
}

/// Exclusive preview lease. Retire the old preview before returning the item to its source.
#[derive(Default, Debug)]
pub struct PreviewMount {
    item: Option<ItemId>,
    live: bool,
    ready: bool,
    unmount: bool,
}

impl PreviewMount {
    /// Acquire a lease for a single open item. A second lease requires explicit release.
    pub fn acquire(
        &mut self,
        core: &Dockspace,
        source: DragSource,
        custom: Option<CustomPreviewPolicy>,
    ) -> Option<ItemId> {
        if self.item.is_some() {
            return None;
        }
        let item = core.single_visible_source_item(source)?;
        self.item = Some(item);
        self.live = custom.is_none();
        self.unmount = custom != Some(CustomPreviewPolicy::KeepSource);
        Some(item)
    }

    /// Item the source renderer must omit.
    pub fn omit_source(&self) -> Option<ItemId> {
        self.item.filter(|_| self.unmount)
    }

    /// Acknowledge an actual source unmount before presenting a live entity.
    pub fn source_unmounted(&mut self, item: ItemId) {
        if self.item == Some(item) && self.live {
            self.ready = true;
        }
    }

    /// The sole item the preview renderer may mount live.
    pub fn live_item(&self) -> Option<ItemId> {
        self.item.filter(|_| self.ready)
    }

    /// Call after removing the preview entity.
    pub fn release(&mut self) {
        *self = Self::default();
    }
}

/// Retain hidden and inactive tabs absent from the current layout.
pub fn prune_node_map<T>(core: &Dockspace, map: &mut BTreeMap<NodeId, T>) {
    map.retain(|&node, _| core.has_tabs(node));
}

/// Retain persistent surfaces, including unmounted children.
pub fn prune_surface_map<T>(core: &Dockspace, map: &mut BTreeMap<SurfaceId, T>) {
    // Both iterators are ordered by surface ID.
    let mut live = core.surfaces_iter().peekable();
    map.retain(|&id, _| {
        while live.next_if(|&surface| surface < id).is_some() {}
        live.peek() == Some(&id)
    });
}
