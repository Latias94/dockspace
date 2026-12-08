//! Per-surface motion history and projection of animated layout geometry.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use super::{
    ContainerChromeKind, LayoutMetrics, RootChrome, SolvedTree, SurfaceLayout,
    apply_content_insets, build_solved_edge_dock, carve_edge, clamp_leaf_bounds, solve_floating,
    solve_root_tree, tabs_geometry,
};
use crate::error::DockError;
use crate::geometry::{DockSide, LayoutDirection, LogicalRect};
use crate::ids::{FloatingId, NodeId, RootId, SurfaceId};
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
    nodes: BTreeMap<NodeId, RectMotion>,
    edge_docks: BTreeMap<(DockSide, RootId), EdgeMotion>,
    floating: BTreeMap<FloatingId, RectMotion>,
    drop_preview: Option<RectMotion>,
}

#[derive(Clone, Debug)]
struct EdgeMotion {
    extent: RectMotion,
    open: bool,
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
    ) -> Result<(), DockError> {
        let surface = tree
            .surfaces
            .get(&layout.surface)
            .ok_or(DockError::UnknownSurface(layout.surface))?;
        let motion = self.surfaces.entry(layout.surface).or_default();
        let viewport = (layout.bounds, layout.direction);
        if motion.last_viewport != Some(viewport) {
            *motion = SurfaceMotion {
                last_viewport: Some(viewport),
                ..SurfaceMotion::default()
            };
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
        layout.motion_active = animator.animate_regions(layout)?;
        let mut live_nodes = BTreeSet::new();
        for solved in layout
            .main
            .iter()
            .chain(
                layout
                    .edge_docks
                    .iter()
                    .filter_map(|dock| dock.tree.as_ref()),
            )
            .chain(layout.contained.iter().map(|frame| &frame.tree))
        {
            live_nodes.extend(solved.node_bounds.keys().copied());
        }
        motion.nodes.retain(|node, _| live_nodes.contains(node));
        motion.edge_docks.retain(|&(side, root), _| {
            layout
                .edge_docks
                .iter()
                .any(|dock| dock.side == side && dock.root == root)
        });
        motion
            .floating
            .retain(|id, _| layout.contained.iter().any(|floating| floating.id == *id));
        if let Some(overlay) = &mut layout.overlay
            && let Some(target) = overlay.drop_preview
        {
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
        }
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

impl Animator<'_> {
    fn animate_regions(&mut self, layout: &mut SurfaceLayout) -> Result<bool, DockError> {
        // Solve each moving drawer and the main root against one shared partition, so panes and
        // their clips follow the same boundary even when several drawers animate together.
        let mut main_bounds = layout.bounds;
        let mut edge_active = false;
        let mut edge_tree_active = false;
        let empty_grids = BTreeMap::new();
        for dock in &mut layout.edge_docks {
            let spec = &self.surface.edge_docks[&dock.side];
            let extent =
                LogicalRect::new(0.0, 0.0, dock.bounds.axis_extent(dock.side.axis()), 0.0)?;
            let tracker = self
                .motion
                .edge_docks
                .entry((dock.side, dock.root))
                .or_insert_with(|| EdgeMotion {
                    extent: RectMotion::new(extent),
                    open: dock.open,
                });
            let sample = sample_rect(&mut tracker.extent, extent, self.transition, self.now);
            tracker.open = dock.open || (sample.is_active() && tracker.open);
            let changing = sample.is_active() || sample.rect() != extent;
            edge_active |= changing;
            let bounds = carve_edge(&mut main_bounds, dock.physical_side, sample.rect().width())?;
            let reflow = changing || (edge_active && dock.bounds != bounds);
            if reflow {
                let mut overflow = false;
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
                    layout.bounds,
                    layout.direction,
                    self.metrics,
                    &empty_grids,
                    &mut overflow,
                )?;
                dock.resize_handle = None;
            }
            if let Some(solved) = &mut dock.tree {
                edge_tree_active |= self.animate_tree(
                    solved,
                    dock.root,
                    dock.bounds.clamp_to(layout.bounds),
                    reflow,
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
                layout.main = Some(solve_root_tree(
                    self.tree,
                    self.policy,
                    self.config,
                    self.surface,
                    root,
                    main_bounds,
                    main_bounds.clamp_to(layout.bounds),
                    layout.direction,
                    self.metrics,
                    &empty_grids,
                    &mut overflow,
                )?);
            }
        }
        if let Some(solved) = &mut layout.main {
            let root = match layout.zoomed {
                Some(crate::ZoomTarget::Root(root)) => Some(root),
                Some(crate::ZoomTarget::Node(node)) => self
                    .tree
                    .find_surface_and_root_of_node(node)
                    .map(|(_, root)| root),
                None => self.surface.main_root,
            };
            if let Some(root) = root {
                active |= self.animate_tree(solved, root, layout.main_bounds, edge_active)?;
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
                    layout.bounds,
                    layout.direction,
                    self.metrics,
                    &empty_grids,
                )?;
                for slot in &mut floating.resize_edges {
                    slot.operable = false;
                }
            }
            active |= self.animate_tree(
                &mut floating.tree,
                floating.root,
                floating.content_bounds.clamp_to(floating.clip_bounds),
                reflow,
            )?;
        }
        Ok(active)
    }

    fn animate_tree(
        &mut self,
        tree: &mut SolvedTree,
        root: RootId,
        clip: LogicalRect,
        reflow: bool,
    ) -> Result<bool, DockError> {
        if reflow {
            // The region already follows an animated boundary. Rebase its node history
            // when it settles, including when the host skips directly to the final frame.
            self.motion
                .nodes
                .retain(|node, _| !tree.node_bounds.contains_key(node));
            tree.splitters.clear();
            tree.junctions.clear();
            return Ok(true);
        }
        let mut moving = false;
        let mut moved = BTreeSet::new();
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
        if moving {
            // Target-position dividers would cut through interpolated children.
            tree.splitters.clear();
            tree.junctions.clear();
        }
        if moved.is_empty() {
            return Ok(moving);
        }

        let chrome = RootChrome::new(self.surface, root);
        let mut tab_contents = BTreeMap::new();
        for tabs in &mut tree.tabs {
            if moved.contains(&tabs.node) {
                let active = tabs.selected.and_then(crate::TabKey::item);
                let count = tabs.members.iter().filter(|tab| tab.visible).count();
                let show_bar = chrome.show_tab_bar(
                    tabs.node,
                    self.policy.effective_tab_bar_visibility(active),
                    count,
                );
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
            _ => self.tree.roots[&root].node,
        };
        let mut clips = BTreeMap::new();
        self.collect_node_clips(
            first_node,
            clip,
            &tree.node_bounds,
            &tab_contents,
            &mut clips,
        );
        for tabs in &mut tree.tabs {
            tabs.content_clip = clips[&tabs.node];
        }
        for pane in &mut tree.panes {
            if moved.contains(&pane.node) {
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
                pane.layout_bounds = clamp_leaf_bounds(slot, self.metrics.pane_sizing(pane.item))?;
            }
            // The clip also follows moving ancestors when a pane's own slot is stationary.
            let clipped = pane.layout_bounds.clamp_to(clips[&pane.node]);
            if pane.clip_bounds != clipped {
                pane.clip_bounds = clipped;
            }
        }
        Ok(moving)
    }

    fn collect_node_clips(
        &self,
        node: NodeId,
        clip: LogicalRect,
        node_bounds: &BTreeMap<NodeId, LogicalRect>,
        tab_contents: &BTreeMap<NodeId, LogicalRect>,
        clips: &mut BTreeMap<NodeId, LogicalRect>,
    ) {
        let clip = tab_contents
            .get(&node)
            .map_or(clip, |content| content.clamp_to(clip));
        clips.insert(node, clip);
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

fn sample_rect(
    tracker: &mut RectMotion,
    target: LogicalRect,
    transition: Transition,
    now: Duration,
) -> RectMotionSample {
    tracker.retarget(target, transition, now);
    tracker.sample(now)
}
