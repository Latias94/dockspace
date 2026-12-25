//! Reusable storage for one surface and one frame of host measurements.
use super::measure::NodeMemo;
use super::tracks::Limit;
use super::{
    BTreeMap, ChromeInsets, ContainerChromeQuery, FastMap, FloatingChromeQuery, FloatingId, ItemId,
    LayoutConfig, LayoutMetrics, LogicalRect, NodeId, PaneSizing, PaneSizingQuery,
    ResolvedGridShape, SolvedTree, SurfaceLayout, TabMemberInfo, detect_junctions, edge_docks,
    junctions,
};
use std::cell::RefCell;

/// Reusable solver output and temporary storage. Use one per mounted surface.
#[derive(Default)]
pub struct SolveBuffers {
    pub(crate) output: Option<SurfaceLayout>,
    pub(crate) heights: Vec<(FloatingId, f64)>,
    pub(crate) cache: MetricsCache,
    pub(crate) scratch: SolverScratch,
}

pub(crate) type GestureLayout<'a> = (&'a SurfaceLayout, &'a [(FloatingId, f64)]);

impl SolveBuffers {
    /// Internal gesture solve without computing or recording a presentation overlay.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn solve_gesture(
        &mut self,
        tree: &super::WorkspaceTree,
        policy: &super::DockPolicy,
        config: &LayoutConfig,
        surface: super::SurfaceId,
        bounds: LogicalRect,
        direction: super::LayoutDirection,
        metrics: &dyn LayoutMetrics,
        frozen: &super::FrozenLayout,
    ) -> Result<GestureLayout<'_>, super::DockError> {
        let cached = self.cache.begin(metrics);
        let layout = super::solve_surface_into(
            tree,
            policy,
            config,
            surface,
            bounds,
            direction,
            &cached,
            frozen,
            &mut self.scratch,
            self.output.take(),
            &mut self.heights,
        )?;
        Ok((self.output.insert(layout), &self.heights))
    }

    /// Last successfully published frame, cleared on failure.
    pub fn layout(&self) -> Option<&SurfaceLayout> {
        self.output.as_ref()
    }

    /// Takes ownership of the last successfully published frame while keeping scratch buffers warm.
    ///
    /// Adapters that wrap each frame in `Rc<SurfaceLayout>` (or similar shared handles) can pair
    /// this with [`Self::recycle_layout`] at the start of the next frame (`Rc::into_inner`) to
    /// reuse all nested layout collections across frames with zero heap allocations.
    pub fn take_layout(&mut self) -> Option<SurfaceLayout> {
        self.output.take()
    }

    /// Recycles an owned [`SurfaceLayout`] back into the reusable output slot so the next
    /// `solve*_into` call reuses its internal collection capacities.
    pub fn recycle_layout(&mut self, layout: SurfaceLayout) {
        self.output = Some(layout);
    }

    /// Takes ownership of the last successfully published frame.
    pub fn into_layout(self) -> Option<SurfaceLayout> {
        self.output
    }
}

#[derive(Default)]
pub(crate) struct MetricsCache {
    panes: FastMap<PaneSizingQuery, PaneSizing>,
    chrome: FastMap<ContainerChromeQuery, ChromeInsets>,
    titles: FastMap<FloatingId, f64>,
}

impl MetricsCache {
    pub(crate) fn begin<'a>(&'a mut self, host: &'a dyn LayoutMetrics) -> impl LayoutMetrics + 'a {
        self.panes.clear();
        self.chrome.clear();
        self.titles.clear();
        self.resume(host)
    }

    pub(crate) fn resume<'a>(&'a mut self, host: &'a dyn LayoutMetrics) -> Cached<'a> {
        Cached {
            host,
            cache: RefCell::new(self),
        }
    }
}

// Interior mutability is limited to one solve. The retained buffers stay Send + Sync.
pub(crate) struct Cached<'a> {
    host: &'a dyn LayoutMetrics,
    cache: RefCell<&'a mut MetricsCache>,
}

impl LayoutMetrics for Cached<'_> {
    fn pane_sizing(&self, item: ItemId) -> PaneSizing {
        self.host.pane_sizing(item)
    }

    fn pane_sizing_for(&self, q: PaneSizingQuery) -> PaneSizing {
        *self
            .cache
            .borrow_mut()
            .panes
            .entry(q)
            .or_insert_with(|| self.host.pane_sizing_for(q))
    }

    fn chrome_insets(&self, q: ContainerChromeQuery, c: &LayoutConfig) -> ChromeInsets {
        *self
            .cache
            .borrow_mut()
            .chrome
            .entry(q)
            .or_insert_with(|| self.host.chrome_insets(q, c))
    }

    fn floating_title_height(&self, q: FloatingChromeQuery<'_>, c: &LayoutConfig) -> f64 {
        // A frame has one immutable root and title per floating identity.
        *self
            .cache
            .borrow_mut()
            .titles
            .entry(q.floating)
            .or_insert_with(|| self.host.floating_title_height(q, c))
    }
}

#[derive(Default)]
pub(crate) struct SolverScratch {
    #[cfg(feature = "motion")]
    pub(super) animation: super::animation::AnimationScratch,
    // Zoom can replace the entire main tree, including its BTreeMap nodes.
    // Keep the two presentations separate so both retain their nested storage.
    pub(super) parked: [Option<SurfaceLayout>; 2],
    pub(super) floating_indices: FastMap<FloatingId, usize>,
    pub(super) hidden_drawers: Vec<(super::DockSide, SolvedTree)>,
    pub(crate) drag: crate::interaction::DragScratch,
    pub(super) main_memo: FastMap<NodeId, NodeMemo>,
    pub(super) main_shapes: FastMap<NodeId, ResolvedGridShape>,
    pub(super) root_memo: FastMap<NodeId, NodeMemo>,
    pub(super) root_shapes: FastMap<NodeId, ResolvedGridShape>,
    pub(super) work: TreeScratch,
    pub(super) ranges: Vec<(edge_docks::Sample, edge_docks::Sample)>,
    pub(super) samples: Vec<(NodeId, ResolvedGridShape)>,
}

impl SolverScratch {
    pub(crate) fn park(&mut self, frame: SurfaceLayout) {
        let slot = usize::from(frame.zoomed.is_some());
        self.parked[slot] = Some(frame);
    }

    pub(crate) fn park_hidden_drawer(&mut self, side: super::DockSide, tree: SolvedTree) {
        if let Some((_, slot)) = self
            .hidden_drawers
            .iter_mut()
            .find(|(existing, _)| *existing == side)
        {
            *slot = tree;
        } else {
            self.hidden_drawers.push((side, tree));
        }
    }
}

#[derive(Default)]
pub(super) struct TreeScratch {
    pub weights: Vec<f64>,
    pub limits: Vec<Limit>,
    pub extents: Vec<f64>,
    pub indices: Vec<usize>,
    pub rects: Vec<LogicalRect>,
    pub junctions: junctions::Scratch,
    pub titles: Vec<String>,
    pub members: Vec<Vec<TabMemberInfo>>,
    seen: FastMap<NodeId, bool>,
}

impl TreeScratch {
    pub fn begin(&mut self, out: &mut SolvedTree, bounds: LogicalRect) {
        self.seen.clear();
        out.measured.clear();
        self.rects.clear();
        self.indices.clear();
        self.limits.clear();
        out.bounds = Some(bounds);
        out.panes.clear();
        out.splitters.clear();
        out.empty_grid_cells.clear();
        self.members
            .extend(out.tabs.drain(..).rev().map(|t| t.members));
    }
    pub fn record(&mut self, out: &mut SolvedTree, id: NodeId, bounds: LogicalRect) {
        self.seen.insert(id, false);
        update(&mut out.node_bounds, id, bounds);
    }
    pub fn grid(&mut self, out: &mut SolvedTree, id: NodeId, shape: ResolvedGridShape) {
        self.seen.insert(id, true);
        update(&mut out.grid_shapes, id, shape);
    }
    pub fn finish(&mut self, out: &mut SolvedTree, config: &LayoutConfig) {
        out.node_bounds.retain(|id, _| self.seen.contains_key(id));
        out.grid_shapes
            .retain(|id, _| self.seen.get(id) == Some(&true));
        detect_junctions(out, config, &mut self.junctions);
    }
}
pub(super) fn update<T>(map: &mut BTreeMap<NodeId, T>, id: NodeId, value: T) {
    if let Some(slot) = map.get_mut(&id) {
        *slot = value;
    } else {
        map.insert(id, value);
    }
}
