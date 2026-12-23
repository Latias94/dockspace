//! Window placement, exclusive preview ownership and model-based cache pruning.
use dockspace::{
    Dockspace, DragSource, ItemId, NodeId, SurfaceId, ViewportPlacement, ViewportWindowState,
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
}

impl PlacementSync {
    /// Queue a desired placement. Identical requests are idempotent.
    pub fn request(&mut self, placement: ViewportPlacement, minimized: bool) {
        if self
            .desired
            .is_some_and(|d| d.placement == placement && d.minimized == minimized)
        {
            return;
        }
        let revision = self.desired.map_or(1, |d| d.revision + 1);
        self.desired = Some(PlacementWrite {
            placement,
            minimized,
            revision,
        });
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
