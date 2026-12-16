//! Joint allocation of edge drawers and the remaining main root.

use std::collections::BTreeMap;

use super::measure::{NodeMemo, RootChrome, precompute_grid_shapes, premeasure_node};
use super::{FastMap, LayoutMetrics, ResolvedGridShape, SurfaceLayout, fast_map_with_capacity};
use crate::error::DockError;
use crate::geometry::{Axis, DockSide, LayoutDirection, LogicalPoint, LogicalRect, LogicalSize};
use crate::ids::NodeId;
use crate::model::GridShape;
use crate::policy::{DockPolicy, LayoutConfig};
use crate::tree::{EdgeDock, NodeKind, Root, Surface, WorkspaceTree};

#[derive(Clone, Copy)]
struct Drawer<'a> {
    dock: &'a EdgeDock,
    gap: f64,
    open: bool,
    preferred: f64,
}

impl Drawer<'_> {
    fn visible(self) -> bool {
        self.open || self.dock.collapsed_strip_extent > 0.0
    }

    fn spacing(self) -> f64 {
        if self.visible() { self.gap } else { 0.0 }
    }

    fn minimum(self) -> f64 {
        if self.open {
            self.dock.min_size
        } else {
            self.dock.collapsed_strip_extent
        }
    }
}

pub(super) struct MeasuredMain {
    pub(super) shapes: BTreeMap<NodeId, ResolvedGridShape>,
    pub(super) memo: FastMap<NodeId, NodeMemo>,
}

pub(crate) struct EdgeDockPlacement<'a> {
    pub(super) dock: &'a EdgeDock,
    pub(super) open: bool,
    pub(super) bounds: LogicalRect,
    pub(super) gap: f64,
}

pub(crate) struct EdgeDockBudget<'a> {
    pub(super) placements: Vec<EdgeDockPlacement<'a>>,
    pub(super) main_bounds: LogicalRect,
    pub(super) main: Option<MeasuredMain>,
    pub(super) min_required_size: LogicalSize,
    pub(super) auto_collapsed: Vec<DockSide>,
    pub(super) overflowed: bool,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct FrozenLayout {
    pub(crate) grids: BTreeMap<NodeId, ResolvedGridShape>,
    budget: Option<Box<FrozenBudget>>,
}

#[derive(Clone, Debug)]
struct FrozenBudget {
    config: LayoutConfig,
    bounds: LogicalRect,
    direction: LayoutDirection,
    main_bounds: LogicalRect,
    min_required_size: LogicalSize,
    auto_collapsed: Vec<DockSide>,
    drawers: Vec<(EdgeDock, LogicalRect, f64)>,
}

impl FrozenLayout {
    pub(crate) fn capture(
        layout: &SurfaceLayout,
        surface: &Surface,
        config: &LayoutConfig,
    ) -> Self {
        let grids = layout.grid_shapes(&BTreeMap::new());
        let budget = (layout
            .main
            .as_ref()
            .is_some_and(|main| !main.grid_shapes.is_empty())
            && layout.edge_docks.iter().any(|dock| !dock.is_island()))
        .then(|| {
            Box::new(FrozenBudget {
                config: config.clone(),
                bounds: layout.padded_bounds,
                direction: layout.direction,
                main_bounds: layout.main_bounds,
                min_required_size: layout.min_required_size,
                auto_collapsed: layout.auto_collapsed_edge_docks.clone(),
                drawers: layout
                    .edge_docks
                    .iter()
                    .filter(|dock| !dock.is_island())
                    .map(|dock| {
                        (
                            surface.edge_docks[&dock.side].clone(),
                            dock.bounds,
                            dock.allocated_gap,
                        )
                    })
                    .collect(),
            })
        });
        Self { grids, budget }
    }
}

impl EdgeDockBudget<'_> {
    pub(crate) fn open_extent(&self, side: DockSide) -> Option<f64> {
        self.placements
            .iter()
            .find(|p| p.dock.side == side)
            .map(|p| {
                if p.open {
                    p.bounds.axis_extent(side.axis())
                } else {
                    p.dock.min_size
                }
            })
    }
}

#[derive(Clone, Copy, Default)]
struct Extents {
    width: f64,
    height: f64,
}

impl Extents {
    fn from_bounds(bounds: LogicalRect) -> Self {
        Self {
            width: bounds.width(),
            height: bounds.height(),
        }
    }

    fn axis(self, axis: Axis) -> f64 {
        match axis {
            Axis::Horizontal => self.width,
            Axis::Vertical => self.height,
        }
    }

    fn fits(self, bounds: LogicalRect) -> bool {
        !self.overflows(bounds, Axis::Horizontal) && !self.overflows(bounds, Axis::Vertical)
    }

    fn overflows(self, bounds: LogicalRect, axis: Axis) -> bool {
        bounds.axis_extent(axis) + 1e-6 < self.axis(axis)
    }

    fn with_axis(self, axis: Axis, extent: f64) -> Self {
        match axis {
            Axis::Horizontal => Self {
                width: extent,
                ..self
            },
            Axis::Vertical => Self {
                height: extent,
                ..self
            },
        }
    }
}

struct Partition<'a> {
    placements: Vec<EdgeDockPlacement<'a>>,
    main_bounds: LogicalRect,
}

struct Fit<'a> {
    partition: Partition<'a>,
    required: Extents,
    overflowed: bool,
}

impl<'a> Fit<'a> {
    fn new(
        partition: Partition<'a>,
        demand: Extents,
        drawers: &[Drawer<'_>],
        bounds: LogicalRect,
    ) -> Self {
        let required = required_size(demand, drawers);
        let reservations_fit =
            partition
                .placements
                .iter()
                .zip(drawers)
                .all(|(placement, drawer)| {
                    placement.bounds.axis_extent(drawer.dock.side.axis()) + 1e-6 >= drawer.minimum()
                });
        Self {
            overflowed: !reservations_fit
                || !demand.fits(partition.main_bounds)
                || !required.fits(bounds),
            partition,
            required,
        }
    }
}

// Logical left/top have priority over right/bottom. The physical sides are mirrored only
// when carving. Each drawer leaves room for the minimum extent of the later drawers.
fn partition<'a>(
    drawers: &[Drawer<'a>],
    bounds: LogicalRect,
    direction: LayoutDirection,
    main_min: Extents,
    minimum_only: bool,
) -> Result<Partition<'a>, DockError> {
    let mut main_bounds = bounds;
    let mut placements = Vec::with_capacity(drawers.len());
    for (index, &drawer) in drawers.iter().enumerate() {
        let side = drawer.dock.side;
        let axis = side.axis();
        let later_min = reserved_extent(&drawers[index + 1..], axis);
        let room = (main_bounds.axis_extent(axis) - main_min.axis(axis) - later_min).max(0.0);
        let gap = drawer.spacing().min(room);
        let available = room - gap;
        let wanted = if drawer.open && !minimum_only {
            drawer.preferred
        } else {
            drawer.minimum()
        };
        let bounds = carve_edge(
            &mut main_bounds,
            side.physical(direction),
            wanted.min(available),
        )?;
        carve_edge(&mut main_bounds, side.physical(direction), gap)?;
        placements.push(EdgeDockPlacement {
            dock: drawer.dock,
            open: drawer.open,
            bounds,
            gap,
        });
    }
    Ok(Partition {
        placements,
        main_bounds,
    })
}

fn reserved_extent(drawers: &[Drawer<'_>], axis: Axis) -> f64 {
    drawers
        .iter()
        .copied()
        .filter(|drawer| drawer.dock.side.axis() == axis)
        .map(|drawer| drawer.minimum() + drawer.spacing())
        .sum::<f64>()
        .min(f64::MAX)
}

fn required_size(main: Extents, drawers: &[Drawer<'_>]) -> Extents {
    Extents {
        width: (main.width + reserved_extent(drawers, Axis::Horizontal)).min(f64::MAX),
        height: (main.height + reserved_extent(drawers, Axis::Vertical)).min(f64::MAX),
    }
}

struct MainMeasure<'a> {
    tree: &'a WorkspaceTree,
    policy: &'a DockPolicy,
    config: &'a LayoutConfig,
    surface: &'a Surface,
    root: Option<&'a Root>,
    metrics: &'a dyn LayoutMetrics,
    frozen_grids: &'a BTreeMap<NodeId, ResolvedGridShape>,
    has_grid: bool,
    has_auto_grid: bool,
    main: Option<MeasuredMain>,
}

#[derive(Clone)]
struct Sample {
    extent: f64,
    demand: Extents,
    shapes: BTreeMap<NodeId, ResolvedGridShape>,
}

impl MainMeasure<'_> {
    fn demand(&mut self, offered: LogicalRect) -> Extents {
        let Some(root) = self.root else {
            return Extents::default();
        };
        let chrome = RootChrome::new(self.surface, root);
        let mut shapes = BTreeMap::new();
        if self.has_grid {
            shapes.clone_from(self.frozen_grids);
            precompute_grid_shapes(
                self.tree,
                self.policy,
                self.config,
                chrome,
                root.node,
                offered,
                self.metrics,
                &mut shapes,
            );
        }
        let measured = self.main.get_or_insert_with(|| MeasuredMain {
            shapes: BTreeMap::new(),
            memo: fast_map_with_capacity(self.tree.nodes.len()),
        });
        if measured.memo.is_empty() || measured.shapes != shapes {
            measured.shapes = shapes;
            measured.memo.clear();
            premeasure_node(
                self.tree,
                self.policy,
                self.config,
                chrome,
                root.node,
                self.metrics,
                &measured.shapes,
                offered,
                &mut measured.memo,
            );
        }
        let bounds = measured.memo[&root.node].bounds;
        Extents {
            width: bounds.min_w.max(self.config.minimum_pane_size.width()),
            height: bounds.min_h.max(self.config.minimum_pane_size.height()),
        }
    }
}

/// Try shapes between the preferred and minimum drawer reservations. A shape change can put an
/// otherwise viable layout between two overflowing budgets, so measuring the endpoints alone
/// is insufficient. Sweep each axis at both cross-axis limits when both can vary.
fn fit_intermediate_drawers<'a>(
    drawers: &[Drawer<'a>],
    bounds: LogicalRect,
    direction: LayoutDirection,
    preferred: LogicalRect,
    minimum: LogicalRect,
    measure: &mut MainMeasure<'_>,
) -> Result<Option<Fit<'a>>, DockError> {
    let preferred = Extents::from_bounds(preferred);
    let minimum = Extents::from_bounds(minimum);
    for (axis, cross) in [
        (Axis::Horizontal, Axis::Vertical),
        (Axis::Vertical, Axis::Horizontal),
    ] {
        let lo = preferred.axis(axis);
        let hi = minimum.axis(axis);
        if hi - lo <= 1e-6 {
            continue;
        }
        let cross_extents = [preferred.axis(cross), minimum.axis(cross)];
        for (index, cross_extent) in cross_extents.into_iter().enumerate() {
            if index == 1 && cross_extent <= cross_extents[0] + 1e-6 {
                continue;
            }
            let make_partition = |extent| {
                partition(
                    drawers,
                    bounds,
                    direction,
                    preferred
                        .with_axis(axis, extent)
                        .with_axis(cross, cross_extent),
                    false,
                )
            };
            let mut sample = |extent| -> Result<Sample, DockError> {
                let candidate = make_partition(extent)?;
                let demand = measure.demand(candidate.main_bounds);
                let shapes = measure
                    .main
                    .as_ref()
                    .map_or_else(BTreeMap::new, |main| main.shapes.clone());
                Ok(Sample {
                    extent,
                    demand,
                    shapes,
                })
            };
            let mut ranges = vec![(sample(lo)?, sample(hi)?)];
            while let Some((low, high)) = ranges.pop() {
                for probe in [&low, &high] {
                    if probe.demand.axis(cross) <= cross_extent + 1e-6
                        && required_size(probe.demand, drawers).fits(bounds)
                    {
                        let extent = probe.extent.max(probe.demand.axis(axis));
                        if extent <= high.extent {
                            let candidate = sample(extent)?;
                            let fit = Fit::new(
                                make_partition(extent)?,
                                candidate.demand,
                                drawers,
                                bounds,
                            );
                            if !fit.overflowed {
                                return Ok(Some(fit));
                            }
                        }
                    }
                }
                // Within a constant cross-axis extent, equal shapes have identical minimums.
                let mid = f64::midpoint(low.extent, high.extent);
                if low.shapes == high.shapes
                    || high.extent - low.extent <= 1e-6
                    || mid <= low.extent
                    || mid >= high.extent
                {
                    continue;
                }
                let middle = sample(mid)?;
                ranges.push((middle.clone(), high));
                ranges.push((low, middle));
            }
        }
    }
    Ok(None)
}

fn fit_open_drawers<'a>(
    drawers: &[Drawer<'a>],
    bounds: LogicalRect,
    direction: LayoutDirection,
    measure: &mut MainMeasure<'_>,
) -> Result<Fit<'a>, DockError> {
    let preferred = partition(drawers, bounds, direction, Extents::default(), false)?;
    let preferred_main = measure.demand(preferred.main_bounds);
    let preferred = Fit::new(preferred, preferred_main, drawers, bounds);
    if drawers.is_empty() || !preferred.overflowed {
        return Ok(preferred);
    }

    // Keep drawers open while testing tighter budgets. Shrinking a drawer can change an Auto
    // Grid's shape, so even a main minimum measured at the preferred extents is only a hint.
    let proposed = partition(drawers, bounds, direction, preferred_main, false)?;
    let proposed_min = measure.demand(proposed.main_bounds);
    let proposed = Fit::new(proposed, proposed_min, drawers, bounds);
    if !proposed.overflowed || !measure.has_auto_grid {
        return Ok(proposed);
    }

    let minimum = partition(drawers, bounds, direction, Extents::default(), true)?;
    let minimum_main = measure.demand(minimum.main_bounds);
    let minimum = Fit::new(minimum, minimum_main, drawers, bounds);
    let proposed = partition(drawers, bounds, direction, minimum_main, false)?;
    let proposed_min = measure.demand(proposed.main_bounds);
    let proposed = Fit::new(proposed, proposed_min, drawers, bounds);
    if !proposed.overflowed {
        return Ok(proposed);
    }
    if !minimum.overflowed {
        return Ok(minimum);
    }
    if measure.has_auto_grid
        && let Some(fit) = fit_intermediate_drawers(
            drawers,
            bounds,
            direction,
            preferred.partition.main_bounds,
            minimum.partition.main_bounds,
            measure,
        )?
    {
        return Ok(fit);
    }
    // Keep the main area's priority in degraded layouts and report the demand at minimum
    // drawer reservations, which determines whether a collapse can free additional space.
    Ok(Fit {
        required: minimum.required,
        ..proposed
    })
}

/// An Auto Grid's cross-axis minimum may be the reason a drawer has to collapse. Try the
/// allowable horizontal and vertical collapse sequences jointly, preserving each axis's
/// drawer priority and preferring fewer collapses whenever an open budget can be satisfied.
fn fit_auto_collapses<'a>(
    drawers: &[Drawer<'a>],
    bounds: LogicalRect,
    direction: LayoutDirection,
    measure: &mut MainMeasure<'_>,
) -> Result<Option<(Fit<'a>, Vec<DockSide>)>, DockError> {
    let collapsible = |side| {
        drawers
            .iter()
            .position(|d| d.dock.side == side && d.open && d.dock.auto_collapse_below_main_min)
    };
    let horizontal: Vec<_> = [DockSide::Right, DockSide::Left]
        .into_iter()
        .filter_map(collapsible)
        .collect();
    let vertical: Vec<_> = [DockSide::Bottom, DockSide::Top]
        .into_iter()
        .filter_map(collapsible)
        .collect();
    for count in 1..=horizontal.len() + vertical.len() {
        for h_count in (count.saturating_sub(vertical.len())..=count.min(horizontal.len())).rev() {
            let mut candidate = drawers.to_vec();
            let mut collapsed = Vec::with_capacity(count);
            for &index in horizontal[..h_count]
                .iter()
                .chain(&vertical[..count - h_count])
            {
                candidate[index].open = false;
                collapsed.push(candidate[index].dock.side);
            }
            let fit = fit_open_drawers(&candidate, bounds, direction, measure)?;
            if !fit.overflowed {
                return Ok(Some((fit, collapsed)));
            }
        }
    }
    Ok(None)
}

/// Uses the same visible reservations for static layout and a live resize proposal.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_edge_dock_budget<'a>(
    tree: &'a WorkspaceTree,
    policy: &DockPolicy,
    config: &LayoutConfig,
    surface: &'a Surface,
    bounds: LogicalRect,
    direction: LayoutDirection,
    metrics: &dyn LayoutMetrics,
    frozen: &FrozenLayout,
    resize: Option<(DockSide, f64)>,
) -> Result<EdgeDockBudget<'a>, DockError> {
    let (mut drawers, mut islands): (Vec<_>, Vec<_>) = [
        DockSide::Left,
        DockSide::Right,
        DockSide::Top,
        DockSide::Bottom,
    ]
    .into_iter()
    .filter_map(|side| {
        let dock = surface.edge_docks.get(&side)?;
        let root = tree.roots.get(&dock.root)?;
        if !tree.is_node_visible(root.node) {
            return None;
        }
        let proposed = resize.filter(|(resized, _)| *resized == side);
        Some(Drawer {
            gap: config.edge_dock_gap.clamp(0.0, f64::MAX),
            dock,
            open: dock.open || proposed.is_some(),
            preferred: proposed.map_or(dock.size, |(_, size)| size),
        })
    })
    .partition(|drawer| drawer.dock.mode == crate::EdgeDockMode::Docked);
    if let Some(last) = islands.iter_mut().rev().find(|drawer| drawer.visible()) {
        last.gap = 0.0;
    }
    let main_root = surface.main_root.and_then(|id| tree.roots.get(&id));
    let mut measure = MainMeasure {
        tree,
        policy,
        config,
        surface,
        root: main_root,
        metrics,
        frozen_grids: &frozen.grids,
        has_grid: tree
            .nodes
            .values()
            .any(|n| matches!(n.kind, NodeKind::Grid { .. })),
        has_auto_grid: tree.nodes.values().any(|n| {
            matches!(
                n.kind,
                NodeKind::Grid {
                    shape: GridShape::Auto,
                    ..
                }
            )
        }),
        main: None,
    };

    let (mut fit, min_required_size, auto_collapsed) = if let Some(saved) = &frozen.budget
        && saved.bounds == bounds
        && saved.direction == direction
        && saved.config == *config
        && drawers
            .iter()
            .map(|drawer| drawer.dock)
            .eq(saved.drawers.iter().map(|(dock, ..)| dock))
    {
        let placements = drawers
            .iter_mut()
            .zip(&saved.drawers)
            .map(|(drawer, &(_, bounds, gap))| {
                drawer.open &= !saved.auto_collapsed.contains(&drawer.dock.side);
                EdgeDockPlacement {
                    dock: drawer.dock,
                    open: drawer.open,
                    bounds,
                    gap,
                }
            })
            .collect();
        let partition = Partition {
            placements,
            main_bounds: saved.main_bounds,
        };
        let demand = measure.demand(saved.main_bounds);
        (
            Fit::new(partition, demand, &drawers, bounds),
            saved.min_required_size,
            saved.auto_collapsed.clone(),
        )
    } else {
        negotiate_drawers(&mut drawers, bounds, direction, &mut measure)?
    };
    let stage = fit.partition.main_bounds.inset(config.island_inset)?;
    let overlay = partition(&islands, stage, direction, Extents::default(), false)?;
    fit.partition.placements.extend(overlay.placements);
    Ok(EdgeDockBudget {
        placements: fit.partition.placements,
        main_bounds: fit.partition.main_bounds,
        main: measure.main,
        min_required_size,
        auto_collapsed,
        overflowed: fit.overflowed,
    })
}

fn negotiate_drawers<'a>(
    drawers: &mut [Drawer<'a>],
    bounds: LogicalRect,
    direction: LayoutDirection,
    measure: &mut MainMeasure<'_>,
) -> Result<(Fit<'a>, LogicalSize, Vec<DockSide>), DockError> {
    let mut fit = fit_open_drawers(drawers, bounds, direction, measure)?;
    let config = measure.config;
    let min_required_size = LogicalSize::new(
        (fit.required.width + config.surface_padding.horizontal()).min(f64::MAX),
        (fit.required.height + config.surface_padding.vertical()).min(f64::MAX),
    )?;
    let mut auto_collapsed = Vec::new();
    if fit.overflowed
        && measure.has_auto_grid
        && let Some((candidate, collapsed)) =
            fit_auto_collapses(drawers, bounds, direction, measure)?
    {
        fit = candidate;
        auto_collapsed = collapsed;
    }
    // Fall back to main-area priority if no configuration fits (including when the main root
    // alone exceeds the viewport). Reconsider the demand after each collapse.
    while fit.overflowed {
        let candidate = [
            DockSide::Right,
            DockSide::Left,
            DockSide::Bottom,
            DockSide::Top,
        ]
        .into_iter()
        .filter(|side| fit.required.overflows(bounds, side.axis()))
        .find_map(|side| {
            drawers
                .iter()
                .position(|d| d.dock.side == side && d.open && d.dock.auto_collapse_below_main_min)
        });
        let Some(index) = candidate else { break };
        let drawer = &mut drawers[index];
        drawer.open = false;
        auto_collapsed.push(drawer.dock.side);
        fit = fit_open_drawers(drawers, bounds, direction, measure)?;
    }
    measure.demand(fit.partition.main_bounds);
    Ok((fit, min_required_size, auto_collapsed))
}

// Carve in physical directions. Both the static solve and animated frames share this partition.
pub(super) fn carve_edge(
    remaining: &mut LogicalRect,
    side: DockSide,
    extent: f64,
) -> Result<LogicalRect, DockError> {
    let x = remaining.x();
    let y = remaining.y();
    let right = remaining.max().x();
    let bottom = remaining.max().y();
    let (dock_min, dock_max, main_min, main_max) = match side {
        DockSide::Left => {
            let boundary = (x + extent).min(right);
            ((x, y), (boundary, bottom), (boundary, y), (right, bottom))
        }
        DockSide::Right => {
            let boundary = (right - extent).max(x);
            ((boundary, y), (right, bottom), (x, y), (boundary, bottom))
        }
        DockSide::Top => {
            let boundary = (y + extent).min(bottom);
            ((x, y), (right, boundary), (x, boundary), (right, bottom))
        }
        DockSide::Bottom => {
            let boundary = (bottom - extent).max(y);
            ((x, boundary), (right, bottom), (x, y), (right, boundary))
        }
    };
    let rect = |min: (f64, f64), max: (f64, f64)| {
        LogicalRect::from_min_max(
            LogicalPoint::new(min.0, min.1)?,
            LogicalPoint::new(max.0, max.1)?,
        )
    };
    *remaining = rect(main_min, main_max)?;
    Ok(rect(dock_min, dock_max)?)
}
