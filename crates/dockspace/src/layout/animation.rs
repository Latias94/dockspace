//! Per-surface motion history and projection of animated layout geometry.

use super::FastMap;
use std::collections::BTreeMap;
use std::time::Duration;

use super::edge_docks::carve_edge;
use super::measure::{RootChrome, apply_content_insets, clamp_leaf_bounds, tabs_geometry};
use super::solve_tree::{build_solved_edge_dock, solve_floating, solve_root_tree};
use super::{
    ContainerChromeKind, GuideClusterScope, LayoutMetrics, ResolvedGridShape, SolvedTree,
    SurfaceLayout,
};
use crate::error::DockError;
use crate::geometry::{Axis, DockSide, LayoutDirection, LogicalRect};
use crate::ids::{FloatingId, NodeId, RootId, SplitterId, SurfaceId};
use crate::motion::{MotionFrame, RectMotion, RectMotionSample, Transition};
use crate::policy::{DockPolicy, LayoutConfig};
use crate::tree::{NodeKind, Surface, WorkspaceTree};

#[derive(Clone, Debug, Default)]
pub(crate) struct MotionTracker {
    surfaces: BTreeMap<SurfaceId, SurfaceMotion>,
}

#[derive(Clone, Debug, Default)]
struct SurfaceMotion {
    last_viewport: Option<(LogicalRect, LayoutDirection)>,
    config: Option<LayoutConfig>,
    nodes: FastMap<NodeId, RectMotion>,
    grid_splitters: FastMap<SplitterId, GridSplitterMotion>,
    edge_docks: BTreeMap<(DockSide, RootId), EdgeMotion>,
    floating: FastMap<FloatingId, RectMotion>,
    drop_preview: Option<RectMotion>,
    drop_preview_anchor: Option<(Option<GuideClusterScope>, Option<crate::SurfaceHitOwner>)>,
}

#[derive(Clone, Debug)]
struct EdgeMotion {
    reservation: RectMotion,
    display: RectMotion,
    island: bool,
    switching: bool,
    open: bool,
    grid_shapes: BTreeMap<NodeId, ResolvedGridShape>,
}

#[derive(Clone, Debug)]
struct GridSplitterMotion {
    shape: ResolvedGridShape,
    before: RectMotion,
    after: RectMotion,
}

fn grid_node(splitter: SplitterId) -> NodeId {
    match splitter {
        SplitterId::GridTrack { node, .. } | SplitterId::Split { node, .. } => node,
    }
}

impl MotionTracker {
    pub(crate) fn clear_surface(&mut self, surface: SurfaceId) {
        self.surfaces.remove(&surface);
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn animate(
        &mut self,
        layout: &mut SurfaceLayout,
        tree: &WorkspaceTree,
        policy: &DockPolicy,
        config: &LayoutConfig,
        metrics: &dyn LayoutMetrics,
        frame: MotionFrame,
        direct_manipulation: bool,
        drop_preview_scope: Option<GuideClusterScope>,
        scratch: &mut super::SolverScratch,
    ) -> Result<(), DockError> {
        let surface = tree
            .surfaces
            .get(&layout.surface)
            .ok_or(DockError::UnknownSurface(layout.surface))?;
        let motion = self.surfaces.entry(layout.surface).or_default();
        let viewport = (layout.bounds, layout.direction);
        if let Some((previous, direction)) = motion.last_viewport
            && direction == layout.direction
            && previous.size() == layout.bounds.size()
            && motion.config.as_ref() == Some(config)
        {
            if previous.min() != layout.bounds.min() {
                let dx = layout.bounds.x() - previous.x();
                let dy = layout.bounds.y() - previous.y();
                for tracker in motion
                    .nodes
                    .values_mut()
                    .chain(motion.floating.values_mut())
                    .chain(motion.drop_preview.iter_mut())
                {
                    tracker.translate(dx, dy);
                }
                for tracker in motion.grid_splitters.values_mut() {
                    tracker.before.translate(dx, dy);
                    tracker.after.translate(dx, dy);
                }
                for tracker in motion.edge_docks.values_mut() {
                    tracker.display.translate(dx, dy);
                }
                motion.last_viewport = Some(viewport);
            }
        } else {
            // Rebase at the new viewport without dropping the storage of every track.
            motion.nodes.clear();
            motion.grid_splitters.clear();
            motion.floating.clear();
            motion.drop_preview = None;
            motion.drop_preview_anchor = None;
            motion.last_viewport = Some(viewport);
            motion.config = Some(config.clone());
            motion.edge_docks.retain(|&(side, root), tracker| {
                let Some(dock) = layout
                    .edge_docks
                    .iter()
                    .find(|d| d.side == side && d.root == root)
                else {
                    return false;
                };
                // Invalid reservations are reported by animate_regions below.
                let Ok(reservation) = drawer_reservation(dock) else {
                    return false;
                };
                tracker.reservation = RectMotion::new(reservation);
                tracker.display = RectMotion::new(dock.bounds);
                tracker.island = dock.is_island();
                tracker.switching = false;
                tracker.open = dock.open;
                dock.tree.is_some() || tracker.grid_shapes.is_empty()
            });
        }
        let transition = if direct_manipulation {
            Transition::Instant
        } else {
            frame.settings.layout_transition(frame.preference)
        };
        let mut animator = Animator {
            tree,
            surface,
            policy,
            config,
            metrics,
            motion,
            now: frame.now,
            transition,
        };
        let mut regions = std::mem::take(&mut scratch.animation);
        let active = animator.animate_regions(layout, scratch, &mut regions);
        scratch.animation = regions;
        layout.motion_active = active?;
        if layout.zoomed.is_some() {
            // Preserve hidden sibling/drawer/floating tracks while zoomed so unzooming animates
            // smoothly back instead of flashing in 1 frame, while still pruning deleted nodes.
            motion.nodes.retain(|node, _| tree.nodes.contains_key(node));
            motion
                .grid_splitters
                .retain(|&id, _| tree.nodes.contains_key(&grid_node(id)));
            motion.edge_docks.retain(|&(side, root), _| {
                surface
                    .edge_docks
                    .get(&side)
                    .is_some_and(|dock| dock.root == root)
            });
            motion
                .floating
                .retain(|id, _| surface.contained.iter().any(|floating| floating.id == *id));
        } else {
            motion
                .nodes
                .retain(|&id, _| layout.node_bounds(id).is_some());
            motion
                .grid_splitters
                .retain(|&id, _| layout.node_bounds(grid_node(id)).is_some());
            motion.edge_docks.retain(|&(side, root), _| {
                layout
                    .edge_docks
                    .iter()
                    .any(|dock| dock.side == side && dock.root == root)
            });
            motion
                .floating
                .retain(|id, _| layout.contained.iter().any(|floating| floating.id == *id));
        }
        if let Some(overlay) = &mut layout.overlay
            && let Some(target) = overlay.drop_preview
        {
            let scope = drop_preview_scope.or_else(|| {
                overlay
                    .guide_clusters
                    .iter()
                    .find(|cluster| cluster.buttons.iter().any(|button| button.active))
                    .map(|cluster| cluster.scope)
            });
            let anchor = (scope, overlay.target_owner);
            if motion.drop_preview_anchor != Some(anchor) {
                // Interpolate within a target and snap when its container or paint layer changes.
                motion.drop_preview = None;
                motion.drop_preview_anchor = Some(anchor);
            }
            let tracker = motion
                .drop_preview
                .get_or_insert_with(|| RectMotion::new(target));
            let sample = sample_rect(
                tracker,
                target,
                frame.settings.drop_preview_transition(frame.preference),
                frame.now,
            );
            overlay.drop_preview = Some(sample.rect());
            layout.motion_active |= sample.is_active();
        } else {
            motion.drop_preview = None;
            motion.drop_preview_anchor = None;
        }
        layout.motion_active |= frame.settings.is_motion_enabled(frame.preference)
            && layout
                .overlay
                .as_ref()
                .and_then(|overlay| overlay.hovered_tab_dwell)
                .is_some_and(|dwell| dwell.progress < 1.0);
        Ok(())
    }
}

struct Animator<'a> {
    tree: &'a WorkspaceTree,
    surface: &'a Surface,
    policy: &'a DockPolicy,
    config: &'a LayoutConfig,
    metrics: &'a dyn LayoutMetrics,
    motion: &'a mut SurfaceMotion,
    now: Duration,
    transition: Transition,
}

fn drawer_reservation(dock: &super::SolvedEdgeDock) -> Result<LogicalRect, DockError> {
    let (extent, gap) = if dock.is_island() {
        (0.0, 0.0)
    } else {
        (
            dock.bounds.axis_extent(dock.side.axis()),
            dock.allocated_gap,
        )
    };
    Ok(LogicalRect::new(0.0, 0.0, extent, gap)?)
}

impl Animator<'_> {
    fn animate_regions(
        &mut self,
        layout: &mut SurfaceLayout,
        scratch: &mut super::SolverScratch,
        frame: &mut AnimationScratch,
    ) -> Result<bool, DockError> {
        // Solve each moving drawer and the main root against one shared partition, so panes and
        // their clips follow the same boundary even when several drawers animate together.
        let mut main_bounds = layout.padded_bounds;
        let mut edge_active = false;
        let mut edge_tree_active = false;
        let samples = &mut frame.samples;
        let regions = &mut frame.regions;
        let live = |s: &DockSide| layout.edge_docks.iter().any(|d| d.side == *s);
        samples.retain(|s, _| live(s));
        regions.retain(|s, _| live(s));
        for dock in &layout.edge_docks {
            let reservation = drawer_reservation(dock)?;
            let tracker = self
                .motion
                .edge_docks
                .entry((dock.side, dock.root))
                .or_insert_with(|| EdgeMotion {
                    reservation: RectMotion::new(reservation),
                    display: RectMotion::new(dock.bounds),
                    island: dock.is_island(),
                    switching: false,
                    open: dock.open,
                    grid_shapes: BTreeMap::new(),
                });
            if let Some(solved) = &dock.tree {
                tracker
                    .grid_shapes
                    .retain(|id, _| solved.grid_shapes.contains_key(id));
                for (&id, &shape) in &solved.grid_shapes {
                    super::buffers::update(&mut tracker.grid_shapes, id, shape);
                }
            }
            let reserved = sample_rect(
                &mut tracker.reservation,
                reservation,
                self.transition,
                self.now,
            );
            let displayed =
                sample_rect(&mut tracker.display, dock.bounds, self.transition, self.now);
            let changing = reserved.is_active() || displayed.is_active();
            tracker.switching =
                changing && (tracker.switching || tracker.island != dock.is_island());
            tracker.island = dock.is_island();
            tracker.open = dock.open || (changing && tracker.open);
            edge_active |= changing;
            samples.insert(dock.side, (reserved.rect(), displayed.rect(), changing));
        }
        for (&side, &(reservation, _, _)) in samples.iter() {
            let physical = side.physical(layout.direction);
            let bounds = carve_edge(&mut main_bounds, physical, reservation.width())?;
            regions.insert(side, (bounds, layout.padded_bounds));
            carve_edge(&mut main_bounds, physical, reservation.height())?;
        }
        if !edge_active {
            main_bounds = layout.main_bounds;
        }
        if edge_active {
            for dock in &mut layout.edge_docks {
                if self.motion.edge_docks[&(dock.side, dock.root)].switching {
                    dock.mode = crate::EdgeDockMode::Island;
                }
            }
            layout
                .edge_docks
                .sort_unstable_by_key(|dock| (dock.is_island(), dock.side));
        }
        let mut stage: Option<LogicalRect> = None;
        for dock in layout.edge_docks.iter().filter(|dock| dock.is_island()) {
            let clip = if self.motion.edge_docks[&(dock.side, dock.root)].switching {
                layout.padded_bounds
            } else if let Some(rect) = stage {
                rect
            } else {
                let rect = main_bounds.inset(self.config.island_inset)?;
                stage = Some(rect);
                rect
            };
            regions.insert(dock.side, (samples[&dock.side].1.clamp_to(clip), clip));
        }
        // Resolve in logical side order, independent of the paint layer during a mode switch.
        // Trimming only removes area, so a later pair cannot reopen an earlier intersection.
        for &side in samples.keys() {
            let (mut bounds, clip) = regions[&side];
            for (&prior_side, (prior, _)) in regions.range_mut(..side) {
                separate_drawers(
                    prior,
                    prior_side.physical(layout.direction),
                    &mut bounds,
                    side.physical(layout.direction),
                )?;
            }
            regions.insert(side, (bounds, clip));
        }
        for dock in &mut layout.edge_docks {
            let spec = &self.surface.edge_docks[&dock.side];
            let tracker = &self.motion.edge_docks[&(dock.side, dock.root)];
            let (_, _, changing) = samples[&dock.side];
            let (bounds, clip) = regions[&dock.side];
            let reflow = changing || (edge_active && dock.bounds != bounds);
            if reflow {
                let mut overflow = false;
                let mode = dock.mode;
                *dock = build_solved_edge_dock(
                    self.tree,
                    self.policy,
                    self.config,
                    self.surface,
                    spec,
                    tracker.open,
                    dock.auto_collapsed,
                    dock.physical_side,
                    bounds,
                    dock.allocated_gap,
                    clip,
                    layout.direction,
                    self.metrics,
                    &tracker.grid_shapes,
                    &mut overflow,
                    scratch,
                    dock.tree.take(),
                )?;
                dock.mode = mode;
                dock.resize_handle = None;
            }
            if let Some(solved) = &mut dock.tree {
                edge_tree_active |= self.animate_tree(
                    solved,
                    RootChrome::new(self.surface, &self.tree.roots[&dock.root]),
                    dock.bounds.clamp_to(clip),
                    reflow,
                    &mut frame.nodes,
                    &mut scratch.work.junctions,
                )?;
            }
        }

        let mut active = edge_active || edge_tree_active;
        if edge_active {
            layout.main_bounds = main_bounds;
            if let Some(root) = self
                .surface
                .main_root
                .and_then(|id| self.tree.roots.get(&id))
            {
                let mut overflow = false;
                solve_root_tree(
                    self.tree,
                    self.policy,
                    self.config,
                    RootChrome::new(self.surface, root),
                    root,
                    main_bounds,
                    main_bounds,
                    layout.direction,
                    self.metrics,
                    None,
                    &mut overflow,
                    scratch,
                    layout.main.get_or_insert_default(),
                )?;
            }
        }
        if let Some(solved) = &mut layout.main {
            let root = match layout.zoomed {
                Some(crate::ZoomTarget::Root(root)) => Some(root),
                Some(crate::ZoomTarget::Node(node)) => self
                    .tree
                    .find_surface_and_root_of_node(node)
                    .map(|(_, root)| root),
                Some(crate::ZoomTarget::Item(item)) => self
                    .tree
                    .item_location(item)
                    .filter(|loc| loc.surface == layout.surface)
                    .map(|loc| loc.root),
                None => self.surface.main_root,
            };
            if let Some(root) = root {
                let chrome = RootChrome::new(self.surface, &self.tree.roots[&root]);
                active |= self.animate_tree(
                    solved,
                    chrome,
                    layout.main_bounds,
                    edge_active,
                    &mut frame.nodes,
                    &mut scratch.work.junctions,
                )?;
            }
        }

        for floating in &mut layout.contained {
            let target = floating.outer_bounds;
            let tracker = self
                .motion
                .floating
                .entry(floating.id)
                .or_insert_with(|| RectMotion::new(target));
            let sample = sample_rect(tracker, target, self.transition, self.now);
            let reflow = sample.is_active() || sample.rect() != target;
            active |= reflow;
            if reflow {
                let root = &self.tree.roots[&floating.root];
                let mut previous = (floating.title.take(), std::mem::take(&mut floating.tree));
                *floating = solve_floating(
                    self.tree,
                    self.policy,
                    self.config,
                    self.surface,
                    root,
                    floating.id,
                    floating.z_order,
                    floating.is_frontmost,
                    sample.rect(),
                    layout.padded_bounds,
                    layout.direction,
                    self.metrics,
                    None,
                    scratch,
                    &mut previous,
                )
                .inspect_err(|_| {
                    (floating.title, floating.tree) = previous;
                })?
                .0;
                for slot in &mut floating.resize_edges {
                    slot.operable = false;
                }
            }
            active |= self.animate_tree(
                &mut floating.tree,
                RootChrome::new(self.surface, &self.tree.roots[&floating.root])
                    .with_floating_title_bar(floating.title_bounds, floating.clip_bounds),
                floating.content_bounds.clamp_to(floating.clip_bounds),
                reflow,
                &mut frame.nodes,
                &mut scratch.work.junctions,
            )?;
        }
        Ok(active)
    }

    fn animate_tree(
        &mut self,
        tree: &mut SolvedTree,
        chrome: RootChrome,
        clip: LogicalRect,
        reflow: bool,
        work: &mut NodeScratch,
        junctions: &mut super::junctions::Scratch,
    ) -> Result<bool, DockError> {
        if reflow {
            // The region already follows an animated boundary. Rebase its node history
            // when it settles, keeping visual splitters non-operable so 1px hairlines never vanish.
            self.motion
                .nodes
                .retain(|node, _| !tree.node_bounds.contains_key(node));
            self.motion
                .grid_splitters
                .retain(|&id, _| !tree.grid_shapes.contains_key(&grid_node(id)));
            for splitter in &mut tree.splitters {
                splitter.operable = false;
            }
            junctions.recycle(tree);
            return Ok(true);
        }
        let mut moving = false;
        let moved = &mut work.moved;
        moved.clear();
        for (&node, bounds) in &mut tree.node_bounds {
            let tracker = self
                .motion
                .nodes
                .entry(node)
                .or_insert_with(|| RectMotion::new(*bounds));
            let sample = sample_rect(tracker, *bounds, self.transition, self.now);
            moving |= sample.is_active() || sample.rect() != *bounds;
            if sample.rect() != *bounds {
                moved.insert(node);
                *bounds = sample.rect();
            }
        }
        moving |= self.sample_grid_splitters(tree)?;
        if moving {
            // Keep visual hairlines aligned with interpolated sibling bounds (non-operable during motion)
            // instead of blacking out every 1px divider for 200ms.
            project_animated_splitters(self.tree, tree, self.config, clip);
            junctions.recycle(tree);
        }
        if moved.is_empty() {
            return Ok(moving);
        }

        let tab_contents = &mut work.tabs;
        tab_contents.clear();
        for tabs in &mut tree.tabs {
            if moved.contains(&tabs.node) {
                let active = tabs.selected.and_then(crate::TabKey::item);
                let count = tabs.members.iter().filter(|tab| tab.visible).count();
                let show_bar = chrome.show_tab_bar(self.policy, tabs.node, active, count);
                let kind = if show_bar {
                    ContainerChromeKind::TabsWithBar
                } else {
                    ContainerChromeKind::TabsWithoutBar
                };
                let insets = self.metrics.chrome_insets(
                    chrome.query(tabs.node, kind, active, count, tabs.is_central),
                    self.config,
                );
                tabs.bounds = tree.node_bounds[&tabs.node];
                (tabs.header_bounds, tabs.content_bounds) =
                    tabs_geometry(tabs.bounds, insets, show_bar)?;
            }
            tab_contents.insert(tabs.node, tabs.content_bounds);
        }

        let first_node = match self.surface.zoomed {
            Some(crate::ZoomTarget::Node(node)) => node,
            Some(crate::ZoomTarget::Item(item)) => self
                .tree
                .item_location(item)
                .map_or(chrome.root_node, |loc| loc.node),
            _ => chrome.root_node,
        };
        let clips = &mut work.clips;
        clips.clear();
        self.collect_node_clips(first_node, clip, &tree.node_bounds, tab_contents, clips);
        for tabs in &mut tree.tabs {
            let clip = clips[&tabs.node];
            tabs.header_clip_bounds = tabs.header_bounds.and_then(|header| header.intersect(clip));
            tabs.content_clip = tabs.content_bounds.clamp_to(clip);
        }
        for pane in &mut tree.panes {
            let slot = if let Some(tabs) = pane.tabs_node {
                tab_contents[&tabs]
            } else {
                let outer = tree.node_bounds[&pane.node];
                let insets = self.metrics.chrome_insets(
                    chrome.query(
                        pane.node,
                        ContainerChromeKind::Pane,
                        Some(pane.item),
                        1,
                        false,
                    ),
                    self.config,
                );
                apply_content_insets(outer, insets)?
            };
            if moved.contains(&pane.node) {
                pane.overflowed = super::solve_tree::pane_overflows(slot, pane.sizing);
                pane.layout_bounds =
                    clamp_leaf_bounds(slot, pane.sizing, self.config.overflow_policy)?;
            }
            // The clip also follows moving ancestors when a pane's own slot is stationary.
            pane.clip_bounds = pane
                .layout_bounds
                .clamp_to(slot.clamp_to(clips[&pane.node]));
        }
        Ok(moving)
    }

    fn sample_grid_splitters(&mut self, tree: &mut SolvedTree) -> Result<bool, DockError> {
        let mut moving = false;
        for splitter in &mut tree.splitters {
            let SplitterId::GridTrack { node, axis, .. } = splitter.id else {
                continue;
            };
            let shape = tree.grid_shapes[&node];
            let seed = || GridSplitterMotion {
                shape,
                before: RectMotion::new(splitter.before_bounds),
                after: RectMotion::new(splitter.after_bounds),
            };
            let track = self
                .motion
                .grid_splitters
                .entry(splitter.id)
                .or_insert_with(seed);
            if track.shape != shape {
                // Track indices are meaningful within the resolved shape. Rebase across reflow.
                *track = seed();
            }
            let before = sample_rect(
                &mut track.before,
                splitter.before_bounds,
                self.transition,
                self.now,
            );
            let after = sample_rect(
                &mut track.after,
                splitter.after_bounds,
                self.transition,
                self.now,
            );
            if !before.is_active()
                && !after.is_active()
                && before.rect() == splitter.before_bounds
                && after.rect() == splitter.after_bounds
            {
                continue;
            }
            moving = true;
            let parent = tree.node_bounds[&node];
            let before = before.rect();
            let after = after.rect();
            // The static solver supplies the adjacent track rectangles even for empty cells,
            // in physical order for both LTR and RTL.
            splitter.draw_bounds = match axis {
                Axis::Horizontal => {
                    let x = before.max().x();
                    let thickness = self.config.visual_splitter_thickness(after.x() - x);
                    LogicalRect::new(
                        f64::midpoint(x, after.x()) - thickness * 0.5,
                        parent.y(),
                        thickness,
                        parent.height(),
                    )?
                }
                Axis::Vertical => {
                    let y = before.max().y();
                    let thickness = self.config.visual_splitter_thickness(after.y() - y);
                    LogicalRect::new(
                        parent.x(),
                        f64::midpoint(y, after.y()) - thickness * 0.5,
                        parent.width(),
                        thickness,
                    )?
                }
            };
            splitter.before_bounds = before;
            splitter.after_bounds = after;
        }
        Ok(moving)
    }

    fn collect_node_clips(
        &self,
        node: NodeId,
        clip: LogicalRect,
        node_bounds: &BTreeMap<NodeId, LogicalRect>,
        tab_contents: &FastMap<NodeId, LogicalRect>,
        clips: &mut FastMap<NodeId, LogicalRect>,
    ) {
        // Store the incoming clip for the header. Only descendants inherit the content clip.
        clips.insert(node, clip);
        let clip = tab_contents
            .get(&node)
            .map_or(clip, |content| content.clamp_to(clip));
        let mut visit = |child| {
            if let Some(bounds) = node_bounds.get(&child) {
                self.collect_node_clips(
                    child,
                    bounds.clamp_to(clip),
                    node_bounds,
                    tab_contents,
                    clips,
                );
            }
        };
        match &self.tree.nodes[&node].kind {
            NodeKind::Pane { .. } => {}
            NodeKind::Tabs { children, .. } => {
                for entry in children {
                    if let crate::TabKey::Layout(child) = entry.key {
                        visit(child);
                    }
                }
            }
            NodeKind::Split { children, .. } => {
                for child in children {
                    visit(child.node);
                }
            }
            NodeKind::Grid { children, .. } => {
                for &child in children {
                    visit(child);
                }
            }
        }
    }
}

fn clear_distance(bounds: LogicalRect, side: DockSide, overlap: LogicalRect) -> f64 {
    // Orient the axis inward. Round up only if adding the distance back in carve_edge
    // would leave a sliver of positive-area overlap at fractional coordinates.
    let (start, end) = match side {
        DockSide::Left => (bounds.x(), overlap.max().x()),
        DockSide::Right => (-bounds.max().x(), -overlap.x()),
        DockSide::Top => (bounds.y(), overlap.max().y()),
        DockSide::Bottom => (-bounds.max().y(), -overlap.y()),
    };
    let distance = (end - start).max(0.0);
    if start + distance < end {
        distance.next_up()
    } else {
        distance
    }
}

fn separate_drawers(
    a: &mut LogicalRect,
    side_a: DockSide,
    b: &mut LogicalRect,
    side_b: DockSide,
) -> Result<(), DockError> {
    let Some(overlap) = a.intersect(*b) else {
        return Ok(());
    };
    // Measure from each drawer's edge so asymmetric insets never change the trim origin.
    let mut depth = clear_distance(*b, side_a, overlap);
    if side_a.axis() != side_b.axis() {
        depth = depth.min(clear_distance(*a, side_b, overlap));
        carve_edge(a, side_b, depth)?;
    }
    carve_edge(b, side_a, depth)?;
    Ok(())
}

fn project_animated_splitters(
    workspace: &WorkspaceTree,
    solved: &mut SolvedTree,
    config: &LayoutConfig,
    clip: LogicalRect,
) {
    solved.splitters.retain_mut(|splitter| {
        splitter.operable = false;
        let projected = match splitter.id {
            SplitterId::Split { node, index } => {
                workspace
                    .nodes
                    .get(&node)
                    .and_then(|entry| match &entry.kind {
                        NodeKind::Split { axis, children } => {
                            let before_node = children.get(index)?.node;
                            let after_node = children
                                .iter()
                                .skip(index + 1)
                                .find(|c| solved.node_bounds.contains_key(&c.node))?
                                .node;
                            let a = *solved.node_bounds.get(&before_node)?;
                            let b = *solved.node_bounds.get(&after_node)?;
                            let parent = solved.node_bounds.get(&node).copied().unwrap_or(clip);
                            match axis {
                                Axis::Horizontal => {
                                    let (left, right) =
                                        if a.x() <= b.x() { (a, b) } else { (b, a) };
                                    let mid_x = f64::midpoint(left.max().x(), right.x());
                                    let thickness = config
                                        .visual_splitter_thickness(right.x() - left.max().x());
                                    LogicalRect::new(
                                        mid_x - thickness * 0.5,
                                        parent.y(),
                                        thickness,
                                        parent.height(),
                                    )
                                    .ok()
                                }
                                Axis::Vertical => {
                                    let (top, bottom) =
                                        if a.y() <= b.y() { (a, b) } else { (b, a) };
                                    let mid_y = f64::midpoint(top.max().y(), bottom.y());
                                    let thickness = config
                                        .visual_splitter_thickness(bottom.y() - top.max().y());
                                    LogicalRect::new(
                                        parent.x(),
                                        mid_y - thickness * 0.5,
                                        parent.width(),
                                        thickness,
                                    )
                                    .ok()
                                }
                            }
                        }
                        _ => None,
                    })
            }
            SplitterId::GridTrack { .. } => Some(splitter.draw_bounds),
        };
        if let Some(draw_bounds) = projected {
            let clamped = draw_bounds.clamp_to(clip);
            if clamped.width() > 0.0 && clamped.height() > 0.0 {
                splitter.draw_bounds = clamped;
                splitter.hit_bounds = clamped;
                return true;
            }
        }
        false
    });
}

fn sample_rect(
    tracker: &mut RectMotion,
    target: LogicalRect,
    transition: Transition,
    now: Duration,
) -> RectMotionSample {
    tracker.retarget(target, transition, now);
    tracker.sample(now)
}

#[derive(Default)]
pub(super) struct AnimationScratch {
    samples: BTreeMap<DockSide, (LogicalRect, LogicalRect, bool)>,
    regions: BTreeMap<DockSide, (LogicalRect, LogicalRect)>,
    nodes: NodeScratch,
}

#[derive(Default)]
struct NodeScratch {
    moved: std::collections::HashSet<NodeId>,
    tabs: FastMap<NodeId, LogicalRect>,
    clips: FastMap<NodeId, LogicalRect>,
}
