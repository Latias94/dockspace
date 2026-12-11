//! Canonical composable docking ownership tree, structural commands, and normalization.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use crate::error::DockError;
use crate::geometry::{Axis, DockSide, DropZone, LogicalRect, scaled_sum, weight_share};
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::model::{
    DockLayout, DockNode, DockRoot, DockSurface, EdgeDockSpec, FloatingSpec, GridShape,
    ItemLocation, RootAllocation, SurfaceKind, TabDecl, TabMemberInfo, ViewportPlacement,
    ZoomTarget,
};

/// One direct tab entry stored inside a [`NodeKind::Tabs`] container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TabEntry {
    pub(crate) key: TabKey,
    pub(crate) layout_title: Option<String>,
}

/// One weighted child of a [`NodeKind::Split`] container.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SplitChild {
    pub(crate) node: NodeId,
    pub(crate) weight: f64,
}

/// Internal canonical tree node kind.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum NodeKind {
    Pane {
        item: ItemId,
    },
    Tabs {
        children: Vec<TabEntry>,
        selected: usize,
        mru: Vec<TabKey>,
        central: bool,
    },
    Split {
        axis: Axis,
        children: Vec<SplitChild>,
    },
    Grid {
        shape: GridShape,
        row_weights: Vec<f64>,
        col_weights: Vec<f64>,
        children: Vec<NodeId>,
    },
}

/// One node stored in [`WorkspaceTree`].
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Node {
    pub(crate) id: NodeId,
    pub(crate) kind: NodeKind,
}

/// One docking root (main area, edge drawer, or contained floating root).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Root {
    pub(crate) id: RootId,
    pub(crate) node: NodeId,
    pub(crate) allocation: RootAllocation,
    pub(crate) title: Option<String>,
}

/// One collapsible edge drawer bound to a surface side.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct EdgeDock {
    pub(crate) side: DockSide,
    pub(crate) root: RootId,
    pub(crate) open: bool,
    pub(crate) collapsible: bool,
    pub(crate) size: f64,
    pub(crate) min_size: f64,
    pub(crate) max_size: Option<f64>,
    pub(crate) collapsed_strip_extent: f64,
    pub(crate) auto_collapse_below_main_min: bool,
}

/// One contained floating presentation inside a logical surface.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ContainedFloating {
    pub(crate) id: FloatingId,
    pub(crate) root: RootId,
    pub(crate) bounds: LogicalRect,
}

/// One logical surface (main window, pop-out OS window, or transient provisional preview).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Surface {
    pub(crate) id: SurfaceId,
    pub(crate) kind: SurfaceKind,
    pub(crate) main_root: Option<RootId>,
    pub(crate) edge_docks: BTreeMap<DockSide, EdgeDock>,
    pub(crate) contained: Vec<ContainedFloating>,
    pub(crate) zoomed: Option<ZoomTarget>,
    pub(crate) viewport_placement: Option<ViewportPlacement>,
}

/// Summary of cleanup performed during [`WorkspaceTree::normalize`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct NormalizeReport {
    pub(crate) retired_floatings: Vec<(SurfaceId, FloatingId)>,
    pub(crate) retired_surfaces: Vec<SurfaceId>,
    pub(crate) unzoomed_surfaces: Vec<SurfaceId>,
}

/// Canonical workspace ownership store.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WorkspaceTree {
    next_id: u64,
    next_item_gen: u64,
    pub(crate) primary_surface: SurfaceId,
    pub(crate) surfaces: BTreeMap<SurfaceId, Surface>,
    pub(crate) roots: BTreeMap<RootId, Root>,
    pub(crate) nodes: BTreeMap<NodeId, Node>,
    pub(crate) hidden_items: BTreeSet<ItemId>,
    pub(crate) placeholder_hidden_items: BTreeSet<ItemId>,
    pub(crate) item_generations: BTreeMap<ItemId, u64>,
}

impl WorkspaceTree {
    /// Builds a validated, normalized workspace tree from a declarative [`DockLayout`].
    pub(crate) fn from_layout(layout: DockLayout) -> Result<Self, DockError> {
        Self::from_layout_with_counters(layout, 1, 1)
    }

    /// Builds a validated, normalized workspace tree while preserving monotonic ID & item generation counters.
    pub(crate) fn from_layout_with_counters(
        layout: DockLayout,
        min_next_id: u64,
        min_item_gen: u64,
    ) -> Result<Self, DockError> {
        if layout.surfaces.is_empty() {
            return Err(DockError::InvalidLayout(
                "layout must contain at least one surface",
            ));
        }

        let primary_surface = layout.surfaces[0].id;
        let mut tree = Self {
            next_id: min_next_id.max(1),
            next_item_gen: min_item_gen.max(1),
            primary_surface,
            surfaces: BTreeMap::new(),
            roots: BTreeMap::new(),
            nodes: BTreeMap::new(),
            hidden_items: BTreeSet::new(),
            placeholder_hidden_items: BTreeSet::new(),
            item_generations: BTreeMap::new(),
        };

        let mut seen_items = BTreeSet::new();
        let mut seen_floatings = BTreeSet::new();
        let mut max_external_id = 0_u64;

        for (idx, surf_decl) in layout.surfaces.into_iter().enumerate() {
            max_external_id = max_external_id.max(surf_decl.id.get());
            if tree.surfaces.contains_key(&surf_decl.id) {
                return Err(DockError::DuplicateSurface(surf_decl.id));
            }
            let main_root = if let Some(root_decl) = surf_decl.main {
                max_external_id = max_external_id.max(root_decl.id.get());
                let root_id = tree.insert_root_decl(root_decl, &mut seen_items)?;
                Some(root_id)
            } else {
                None
            };

            let mut edge_docks = BTreeMap::new();
            for dock_decl in surf_decl.edge_docks {
                if edge_docks.contains_key(&dock_decl.side) {
                    return Err(DockError::InvalidLayout(
                        "duplicate edge dock side on surface",
                    ));
                }
                dock_decl.validate()?;
                max_external_id = max_external_id.max(dock_decl.root.id.get());
                let root_id = tree.insert_root_decl(dock_decl.root, &mut seen_items)?;
                edge_docks.insert(
                    dock_decl.side,
                    EdgeDock {
                        side: dock_decl.side,
                        root: root_id,
                        open: dock_decl.open,
                        collapsible: dock_decl.collapsible,
                        size: dock_decl.size.max(dock_decl.min_size),
                        min_size: dock_decl.min_size,
                        max_size: dock_decl.max_size,
                        collapsed_strip_extent: dock_decl.collapsed_strip_extent,
                        auto_collapse_below_main_min: dock_decl.auto_collapse_below_main_min,
                    },
                );
            }

            let mut contained = Vec::with_capacity(surf_decl.floating.len());
            for float_decl in surf_decl.floating {
                max_external_id = max_external_id
                    .max(float_decl.id.get())
                    .max(float_decl.root.id.get());
                if !seen_floatings.insert(float_decl.id) {
                    return Err(DockError::DuplicateFloating(float_decl.id));
                }
                let root_id = tree.insert_root_decl(float_decl.root, &mut seen_items)?;
                contained.push(ContainedFloating {
                    id: float_decl.id,
                    root: root_id,
                    bounds: float_decl.bounds,
                });
            }

            if let Some(placement) = surf_decl.viewport_placement {
                placement.validate()?;
            }
            let kind = if idx == 0 {
                SurfaceKind::Main
            } else {
                SurfaceKind::PopOut
            };
            tree.surfaces.insert(
                surf_decl.id,
                Surface {
                    id: surf_decl.id,
                    kind,
                    main_root,
                    edge_docks,
                    contained,
                    zoomed: None,
                    viewport_placement: surf_decl.viewport_placement,
                },
            );
        }

        if let Some(&hidden) = layout
            .hidden_items
            .iter()
            .chain(&layout.placeholder_hidden_items)
            .find(|&item| !seen_items.contains(item))
        {
            return Err(DockError::UnknownItem(hidden));
        }
        tree.placeholder_hidden_items = layout.placeholder_hidden_items;
        tree.hidden_items = layout.hidden_items;
        tree.placeholder_hidden_items
            .retain(|item| !tree.hidden_items.contains(item));

        tree.normalize()?;
        tree.reserve_id(max_external_id);
        Ok(tree)
    }

    /// Exports the current logical layout as a declarative [`DockLayout`],
    /// always emitting the primary main surface first so round-trips preserve surface identity.
    #[must_use]
    pub(crate) fn to_layout(&self) -> DockLayout {
        let mut ordered_ids: Vec<SurfaceId> = Vec::with_capacity(self.surfaces.len());
        if let Some(primary) = self.surfaces.get(&self.primary_surface)
            && primary.kind != SurfaceKind::Provisional
        {
            ordered_ids.push(primary.id);
        }
        for surface in self.surfaces.values() {
            if surface.kind != SurfaceKind::Provisional && surface.id != self.primary_surface {
                ordered_ids.push(surface.id);
            }
        }

        let mut surfaces = Vec::with_capacity(ordered_ids.len());
        for sid in ordered_ids {
            let Some(surface) = self.surfaces.get(&sid) else {
                continue;
            };
            let main = surface.main_root.and_then(|rid| self.export_root(rid));
            let edge_docks = surface
                .edge_docks
                .values()
                .filter_map(|dock| {
                    Some(EdgeDockSpec {
                        side: dock.side,
                        root: self.export_root(dock.root)?,
                        open: dock.open,
                        collapsible: dock.collapsible,
                        size: dock.size,
                        min_size: dock.min_size,
                        max_size: dock.max_size,
                        collapsed_strip_extent: dock.collapsed_strip_extent,
                        auto_collapse_below_main_min: dock.auto_collapse_below_main_min,
                    })
                })
                .collect();
            let floating = surface
                .contained
                .iter()
                .filter_map(|fl| {
                    Some(FloatingSpec {
                        id: fl.id,
                        root: self.export_root(fl.root)?,
                        bounds: fl.bounds,
                    })
                })
                .collect();
            surfaces.push(DockSurface {
                id: surface.id,
                main,
                edge_docks,
                floating,
                viewport_placement: surface.viewport_placement,
            });
        }
        DockLayout {
            surfaces,
            hidden_items: self.hidden_items.clone(),
            placeholder_hidden_items: self.placeholder_hidden_items.clone(),
        }
    }

    fn export_root(&self, root_id: RootId) -> Option<DockRoot> {
        let root = self.roots.get(&root_id)?;
        let node = self.export_node(root.node)?;
        Some(DockRoot {
            id: root.id,
            node,
            allocation: root.allocation,
            title: root.title.clone(),
        })
    }

    fn export_node(&self, node_id: NodeId) -> Option<DockNode> {
        let node = self.nodes.get(&node_id)?;
        Some(match &node.kind {
            NodeKind::Pane { item } => DockNode::Pane(*item),
            NodeKind::Tabs {
                children,
                selected,
                central,
                ..
            } => DockNode::Tabs {
                tabs: children
                    .iter()
                    .filter_map(|entry| match entry.key {
                        TabKey::Item(item) => Some(TabDecl::Item(item)),
                        TabKey::Layout(sub) => Some(TabDecl::Layout {
                            title: entry.layout_title.clone().unwrap_or_default(),
                            node: Box::new(self.export_node(sub)?),
                        }),
                    })
                    .collect(),
                selected: *selected,
                central: *central,
            },
            NodeKind::Split { axis, children } => DockNode::Split {
                axis: *axis,
                children: children
                    .iter()
                    .filter_map(|c| Some((self.export_node(c.node)?, c.weight)))
                    .collect(),
            },
            NodeKind::Grid {
                shape,
                row_weights,
                col_weights,
                children,
            } => DockNode::Grid {
                shape: *shape,
                row_weights: row_weights.clone(),
                col_weights: col_weights.clone(),
                children: children
                    .iter()
                    .filter_map(|cid| self.export_node(*cid))
                    .collect(),
            },
        })
    }

    pub(crate) const fn next_id(&self) -> u64 {
        self.next_id
    }

    pub(crate) const fn next_item_gen(&self) -> u64 {
        self.next_item_gen
    }

    pub(crate) fn reserve_id(&mut self, id: u64) {
        // MAX marks exhaustion, including when a layout imports MAX itself.
        self.next_id = self.next_id.max(id.saturating_add(1));
    }

    pub(crate) fn register_item_generation(&mut self, item: ItemId) {
        let generation = self.next_item_gen.max(1);
        self.next_item_gen = generation.saturating_add(1);
        self.item_generations.insert(item, generation);
    }

    #[must_use]
    pub(crate) fn item_generation(&self, item: ItemId) -> Option<u64> {
        self.item_generations.get(&item).copied()
    }

    fn alloc_id(&mut self) -> Result<std::num::NonZeroU64, DockError> {
        let id = std::num::NonZeroU64::new(self.next_id)
            .ok_or(DockError::InvalidLayout("identifier space exhausted"))?;
        self.next_id = id
            .get()
            .checked_add(1)
            .ok_or(DockError::InvalidLayout("identifier space exhausted"))?;
        Ok(id)
    }

    pub(crate) fn alloc_node_id(&mut self) -> Result<NodeId, DockError> {
        self.alloc_id().map(NodeId::new)
    }

    pub(crate) fn alloc_root_id(&mut self) -> Result<RootId, DockError> {
        self.alloc_id().map(RootId::new)
    }

    pub(crate) fn alloc_surface_id(&mut self) -> Result<SurfaceId, DockError> {
        self.alloc_id().map(SurfaceId::new)
    }

    pub(crate) fn alloc_floating_id(&mut self) -> Result<FloatingId, DockError> {
        self.alloc_id().map(FloatingId::new)
    }

    pub(crate) fn persistent_surface(&self, id: SurfaceId) -> Result<&Surface, DockError> {
        let surface = self
            .surfaces
            .get(&id)
            .ok_or(DockError::UnknownSurface(id))?;
        if surface.kind == SurfaceKind::Provisional {
            return Err(DockError::InvalidLayout(
                "cannot target provisional surface",
            ));
        }
        Ok(surface)
    }

    pub(crate) fn insert_weighted_root(
        &mut self,
        node: NodeId,
        title: Option<String>,
    ) -> Result<RootId, DockError> {
        let id = self.alloc_root_id()?;
        self.roots.insert(
            id,
            Root {
                id,
                node,
                allocation: RootAllocation::Weighted,
                title,
            },
        );
        Ok(id)
    }

    pub(crate) fn install_main_root(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        title: Option<String>,
    ) -> Result<(), DockError> {
        let root = self.insert_weighted_root(node, title)?;
        let target = self
            .surfaces
            .get_mut(&surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        target.main_root = Some(root);
        Ok(())
    }

    pub(crate) fn install_floating(
        &mut self,
        surface: SurfaceId,
        node: NodeId,
        bounds: LogicalRect,
        title: Option<String>,
    ) -> Result<FloatingId, DockError> {
        let root = self.insert_weighted_root(node, title)?;
        let id = self.alloc_floating_id()?;
        let target = self
            .surfaces
            .get_mut(&surface)
            .ok_or(DockError::UnknownSurface(surface))?;
        target
            .contained
            .push(ContainedFloating { id, root, bounds });
        Ok(id)
    }

    fn insert_root_decl(
        &mut self,
        decl: DockRoot,
        seen_items: &mut BTreeSet<ItemId>,
    ) -> Result<RootId, DockError> {
        if self.roots.contains_key(&decl.id) {
            return Err(DockError::DuplicateRoot(decl.id));
        }
        let node = self.insert_node_decl(decl.node, seen_items)?;
        self.roots.insert(
            decl.id,
            Root {
                id: decl.id,
                node,
                allocation: decl.allocation,
                title: decl.title,
            },
        );
        Ok(decl.id)
    }

    pub(crate) fn insert_node_decl(
        &mut self,
        decl: DockNode,
        seen_items: &mut BTreeSet<ItemId>,
    ) -> Result<NodeId, DockError> {
        let id = self.alloc_node_id()?;
        let kind = match decl {
            DockNode::Pane(item) => {
                if !seen_items.insert(item) {
                    return Err(DockError::DuplicateItem(item));
                }
                self.register_item_generation(item);
                NodeKind::Pane { item }
            }
            DockNode::Tabs {
                tabs,
                selected,
                central,
            } => {
                if tabs.is_empty() && !central {
                    return Err(DockError::InvalidLayout(
                        "non-central tabs container cannot be empty",
                    ));
                }
                let mut entries = Vec::with_capacity(tabs.len());
                for tab in tabs {
                    match tab {
                        TabDecl::Item(item) => {
                            if !seen_items.insert(item) {
                                return Err(DockError::DuplicateItem(item));
                            }
                            self.register_item_generation(item);
                            entries.push(TabEntry {
                                key: TabKey::Item(item),
                                layout_title: None,
                            });
                        }
                        TabDecl::Layout { title, node } => {
                            let child_id = self.insert_node_decl(*node, seen_items)?;
                            entries.push(TabEntry {
                                key: TabKey::Layout(child_id),
                                layout_title: Some(title),
                            });
                        }
                    }
                }
                let selected = if entries.is_empty() {
                    0
                } else {
                    selected.min(entries.len() - 1)
                };
                let mut mru: Vec<TabKey> = entries.iter().map(|e| e.key).collect();
                if let Some(sel_key) = entries.get(selected).map(|e| e.key) {
                    mru.retain(|k| *k != sel_key);
                    mru.insert(0, sel_key);
                }
                NodeKind::Tabs {
                    children: entries,
                    selected,
                    mru,
                    central,
                }
            }
            DockNode::Split { axis, children } => {
                if children.is_empty() {
                    return Err(DockError::InvalidLayout("split container cannot be empty"));
                }
                let mut built = Vec::with_capacity(children.len());
                for (child_decl, weight) in children {
                    if !weight.is_finite() || weight <= 0.0 {
                        return Err(DockError::InvalidWeights);
                    }
                    let child_id = self.insert_node_decl(child_decl, seen_items)?;
                    built.push(SplitChild {
                        node: child_id,
                        weight,
                    });
                }
                normalize_split_weights(&mut built);
                NodeKind::Split {
                    axis,
                    children: built,
                }
            }
            DockNode::Grid {
                shape,
                row_weights,
                col_weights,
                children,
            } => {
                if children.is_empty() {
                    return Err(DockError::InvalidLayout("grid container cannot be empty"));
                }
                if let GridShape::Fixed { rows, columns } = shape {
                    let capacity = rows.get().saturating_mul(columns.get());
                    if children.len() > capacity {
                        return Err(DockError::InvalidLayout(
                            "grid children exceed fixed grid capacity",
                        ));
                    }
                }
                if row_weights
                    .iter()
                    .chain(&col_weights)
                    .any(|w| !w.is_finite() || *w <= 0.0)
                {
                    return Err(DockError::InvalidWeights);
                }
                let mut built = Vec::with_capacity(children.len());
                for child_decl in children {
                    built.push(self.insert_node_decl(child_decl, seen_items)?);
                }
                NodeKind::Grid {
                    shape,
                    row_weights,
                    col_weights,
                    children: built,
                }
            }
        };
        self.nodes.insert(id, Node { id, kind });
        Ok(id)
    }

    /// Runs post-order canonical normalization to a fixpoint across every surface and root.
    pub(crate) fn normalize(&mut self) -> Result<NormalizeReport, DockError> {
        let mut report = NormalizeReport::default();

        // Collect roots referenced by surfaces along with whether empty central anchors may survive.
        // Only the primary Main surface's main_root may persist as an empty central anchor (ADR-0006);
        // emptied floating frames, edge docks, and PopOut roots retire cleanly.
        let mut referenced_roots: BTreeMap<RootId, bool> = BTreeMap::new();
        for surface in self.surfaces.values() {
            if let Some(main_rid) = surface.main_root {
                referenced_roots.insert(main_rid, surface.kind == SurfaceKind::Main);
            }
            for dock in surface.edge_docks.values() {
                referenced_roots.entry(dock.root).or_insert(false);
            }
            for fl in &surface.contained {
                referenced_roots.entry(fl.root).or_insert(false);
            }
        }

        // Normalize all surface-owned roots.
        let mut empty_roots = BTreeSet::new();
        for (root_id, allow_empty_central) in &referenced_roots {
            let Some(root_node) = self.roots.get(root_id).map(|r| r.node) else {
                empty_roots.insert(*root_id);
                continue;
            };
            match self.normalize_node(root_node, *allow_empty_central)? {
                Some(surviving) => {
                    if let Some(root) = self.roots.get_mut(root_id) {
                        root.node = surviving;
                    }
                }
                None => {
                    empty_roots.insert(*root_id);
                }
            }
        }

        // Prune empty roots from surfaces.
        let surface_ids: Vec<SurfaceId> = self.surfaces.keys().copied().collect();
        for sid in surface_ids {
            let Some(surface) = self.surfaces.get_mut(&sid) else {
                continue;
            };
            if let Some(main_id) = surface.main_root
                && empty_roots.contains(&main_id)
            {
                surface.main_root = None;
            }
            surface
                .edge_docks
                .retain(|_, dock| !empty_roots.contains(&dock.root));
            let mut kept_contained = Vec::with_capacity(surface.contained.len());
            for fl in surface.contained.drain(..) {
                if empty_roots.contains(&fl.root) {
                    report.retired_floatings.push((sid, fl.id));
                } else {
                    kept_contained.push(fl);
                }
            }
            surface.contained = kept_contained;
        }

        // Drop empty AND unreferenced roots from `self.roots`.
        let surviving_root_ids: BTreeSet<RootId> = self
            .surfaces
            .values()
            .flat_map(Self::surface_roots)
            .filter(|rid| !empty_roots.contains(rid))
            .collect();
        self.roots.retain(|rid, _| surviving_root_ids.contains(rid));

        // Garbage-collect unreachable nodes, hidden items, and stale item generations.
        let mut reachable_nodes = BTreeSet::new();
        let mut reachable_items = BTreeSet::new();
        let surviving_roots: Vec<NodeId> = self.roots.values().map(|r| r.node).collect();
        for root_node in surviving_roots {
            self.collect_reachable(root_node, &mut reachable_nodes, &mut reachable_items);
        }
        self.nodes.retain(|id, _| reachable_nodes.contains(id));
        self.hidden_items.retain(|id| reachable_items.contains(id));
        self.placeholder_hidden_items
            .retain(|id| reachable_items.contains(id));
        self.item_generations
            .retain(|id, _| reachable_items.contains(id));

        // Validate zoom targets and auto-retire empty PopOut surfaces.
        let surface_ids: Vec<SurfaceId> = self.surfaces.keys().copied().collect();
        for sid in surface_ids {
            let zoom_invalid = self
                .surfaces
                .get(&sid)
                .and_then(|s| s.zoomed)
                .is_some_and(|target| !self.zoom_target_is_valid(sid, target));
            if zoom_invalid {
                if let Some(s) = self.surfaces.get_mut(&sid) {
                    s.zoomed = None;
                }
                report.unzoomed_surfaces.push(sid);
            }

            let retire_popout = self.surfaces.get(&sid).is_some_and(|s| {
                s.kind == SurfaceKind::PopOut
                    && s.main_root.is_none()
                    && s.edge_docks.is_empty()
                    && s.contained.is_empty()
            });
            if retire_popout {
                self.surfaces.remove(&sid);
                report.retired_surfaces.push(sid);
            }
        }

        // Validate PreferCentral roots (keep allocation value; solver handles absence gracefully).
        Ok(report)
    }

    fn normalize_node(
        &mut self,
        node_id: NodeId,
        allow_empty_central: bool,
    ) -> Result<Option<NodeId>, DockError> {
        let Some(kind) = self.nodes.get(&node_id).map(|node| node.kind.clone()) else {
            return Ok(None);
        };
        match kind {
            NodeKind::Pane { .. } => Ok(Some(node_id)),
            NodeKind::Tabs {
                children,
                mut selected,
                mut mru,
                central,
            } => {
                let mut selected_key = None;
                let mut new_children = Vec::with_capacity(children.len());
                for (index, mut entry) in children.into_iter().enumerate() {
                    if let TabKey::Layout(sub) = entry.key {
                        let Some(surviving_sub) = self.normalize_node(sub, allow_empty_central)?
                        else {
                            continue;
                        };
                        if surviving_sub != sub {
                            if let Some(key) = mru.iter_mut().find(|key| **key == entry.key) {
                                *key = TabKey::Layout(surviving_sub);
                            }
                            entry.key = TabKey::Layout(surviving_sub);
                        }
                    }
                    if index == selected {
                        selected_key = Some(entry.key);
                    }
                    new_children.push(entry);
                }
                if new_children.is_empty() {
                    if central && allow_empty_central {
                        if let Some(n) = self.nodes.get_mut(&node_id) {
                            n.kind = NodeKind::Tabs {
                                children: Vec::new(),
                                selected: 0,
                                mru: Vec::new(),
                                central: true,
                            };
                        }
                        return Ok(Some(node_id));
                    }
                    self.nodes.remove(&node_id);
                    return Ok(None);
                }
                let valid_keys: BTreeSet<TabKey> = new_children.iter().map(|e| e.key).collect();
                mru.retain(|k| valid_keys.contains(k));
                for entry in &new_children {
                    if !mru.contains(&entry.key) {
                        mru.push(entry.key);
                    }
                }
                restore_selected_after_removal(&new_children, &mut selected, &mru, selected_key);
                // Keep a temporarily missing tab selected in the durable layout. Presentation
                // will use a visible fallback until the placeholder returns.
                let key = new_children[selected].key;
                if !self.is_tab_key_visible(key)
                    && (self.placeholder_hidden_items.is_empty()
                        || !self.is_tab_key_visible_with(key, &|item| {
                            self.hidden_items.contains(&item)
                        }))
                    && let Some(best_key) =
                        mru.iter().copied().find(|k| self.is_tab_key_visible(*k))
                    && let Some(idx) = new_children.iter().position(|e| e.key == best_key)
                {
                    selected = idx;
                }
                if let Some(n) = self.nodes.get_mut(&node_id) {
                    n.kind = NodeKind::Tabs {
                        children: new_children,
                        selected,
                        mru,
                        central,
                    };
                }
                Ok(Some(node_id))
            }
            NodeKind::Split { axis, children } => {
                let mut flattened: Vec<SplitChild> = Vec::with_capacity(children.len());
                for child in children {
                    let Some(surviving) = self.normalize_node(child.node, allow_empty_central)?
                    else {
                        continue;
                    };
                    let weight = if child.weight.is_finite() && child.weight > 0.0 {
                        child.weight
                    } else {
                        1.0
                    };
                    // Flatten nested same-axis Split conserving relative weights.
                    let nested_same_axis = match self.nodes.get(&surviving) {
                        Some(Node {
                            kind:
                                NodeKind::Split {
                                    axis: sub_axis,
                                    children: sub_children,
                                },
                            ..
                        }) if *sub_axis == axis => Some(sub_children.clone()),
                        _ => None,
                    };
                    if let Some(sub_children) = nested_same_axis {
                        let sub_sum: f64 = sub_children.iter().map(|c| c.weight).sum();
                        let scale = if sub_sum > 0.0 {
                            weight / sub_sum
                        } else {
                            weight / (sub_children.len().max(1) as f64)
                        };
                        for sub in sub_children {
                            flattened.push(SplitChild {
                                node: sub.node,
                                weight: (sub.weight * scale).max(f64::from_bits(1)),
                            });
                        }
                        self.nodes.remove(&surviving);
                    } else {
                        flattened.push(SplitChild {
                            node: surviving,
                            weight,
                        });
                    }
                }
                match flattened.len() {
                    0 => {
                        self.nodes.remove(&node_id);
                        Ok(None)
                    }
                    1 => {
                        let sole = flattened[0].node;
                        self.nodes.remove(&node_id);
                        Ok(Some(sole))
                    }
                    _ => {
                        normalize_split_weights(&mut flattened);
                        if let Some(n) = self.nodes.get_mut(&node_id) {
                            n.kind = NodeKind::Split {
                                axis,
                                children: flattened,
                            };
                        }
                        Ok(Some(node_id))
                    }
                }
            }
            NodeKind::Grid {
                shape,
                row_weights,
                col_weights,
                children,
            } => {
                let slots = children
                    .into_iter()
                    .map(|child| self.normalize_node(child, allow_empty_central))
                    .collect::<Result<Vec<_>, _>>()?;
                let surviving =
                    self.compact_grid_slots(node_id, shape, row_weights, col_weights, &slots)?;
                if surviving == Some(node_id)
                    && matches!(self.nodes[&node_id].kind, NodeKind::Split { .. })
                {
                    // The new row splits may themselves contain same-axis splits.
                    return self.normalize_node(node_id, allow_empty_central);
                }
                Ok(surviving)
            }
        }
    }

    fn compact_grid_slots(
        &mut self,
        grid_id: NodeId,
        shape: GridShape,
        row_weights: Vec<f64>,
        col_weights: Vec<f64>,
        slots: &[Option<NodeId>],
    ) -> Result<Option<NodeId>, DockError> {
        let children: Vec<_> = slots.iter().flatten().copied().collect();
        if children.len() < 2 {
            self.nodes.remove(&grid_id);
            return Ok(children.first().copied());
        }
        let kind = match shape {
            GridShape::Fixed { rows, columns }
                if slots.len() != rows.get().saturating_mul(columns.get())
                    || children.len() != slots.len() =>
            {
                self.compact_fixed_grid(slots, columns, &row_weights, &col_weights, children)?
            }
            _ => NodeKind::Grid {
                shape,
                row_weights,
                col_weights,
                children,
            },
        };
        self.nodes.insert(grid_id, Node { id: grid_id, kind });
        Ok(Some(grid_id))
    }

    fn compact_fixed_grid(
        &mut self,
        slots: &[Option<NodeId>],
        columns: NonZeroUsize,
        row_weights: &[f64],
        col_weights: &[f64],
        children: Vec<NodeId>,
    ) -> Result<NodeKind, DockError> {
        let mut rows: Vec<_> = slots
            .chunks(columns.get())
            .enumerate()
            .filter_map(|(row, slots)| {
                let cells: Vec<_> = slots
                    .iter()
                    .enumerate()
                    .filter_map(|(col, &child)| child.map(|node| (col, node)))
                    .collect();
                (!cells.is_empty()).then_some((row, cells))
            })
            .collect();
        let first_row_columns = || rows[0].1.iter().map(|&(col, _)| col);
        if rows.len() > 1
            && first_row_columns().len() > 1
            && rows[1..]
                .iter()
                .all(|(_, cells)| first_row_columns().eq(cells.iter().map(|&(col, _)| col)))
        {
            return Ok(NodeKind::Grid {
                shape: GridShape::Fixed {
                    rows: NonZeroUsize::new(rows.len()).expect("multiple surviving rows"),
                    columns: NonZeroUsize::new(first_row_columns().len())
                        .expect("multiple surviving columns"),
                },
                row_weights: normalized_grid_weights(row_weights, rows.iter().map(|(row, _)| *row)),
                col_weights: normalized_grid_weights(col_weights, first_row_columns()),
                children,
            });
        }

        let horizontal_split = |cells: Vec<(usize, NodeId)>| {
            let mut children: Vec<_> = cells
                .into_iter()
                .map(|(col, node)| SplitChild {
                    node,
                    weight: col_weights.get(col).copied().unwrap_or(1.0),
                })
                .collect();
            normalize_split_weights(&mut children);
            NodeKind::Split {
                axis: Axis::Horizontal,
                children,
            }
        };
        if rows.len() == 1 {
            let (_, cells) = rows.pop().expect("one surviving row");
            return Ok(horizontal_split(cells));
        }

        let mut row_children = Vec::with_capacity(rows.len());
        for (row, cells) in rows {
            let node = if let [(_, sole)] = cells.as_slice() {
                *sole
            } else {
                let id = self.alloc_node_id()?;
                self.nodes.insert(
                    id,
                    Node {
                        id,
                        kind: horizontal_split(cells),
                    },
                );
                id
            };
            row_children.push(SplitChild {
                node,
                weight: row_weights.get(row).copied().unwrap_or(1.0),
            });
        }
        normalize_split_weights(&mut row_children);
        Ok(NodeKind::Split {
            axis: Axis::Vertical,
            children: row_children,
        })
    }

    fn collect_reachable(
        &self,
        node_id: NodeId,
        nodes: &mut BTreeSet<NodeId>,
        items: &mut BTreeSet<ItemId>,
    ) {
        if !nodes.insert(node_id) {
            return;
        }
        let Some(node) = self.nodes.get(&node_id) else {
            return;
        };
        match &node.kind {
            NodeKind::Pane { item } => {
                items.insert(*item);
            }
            NodeKind::Tabs { children, .. } => {
                for entry in children {
                    match entry.key {
                        TabKey::Item(item) => {
                            items.insert(item);
                        }
                        TabKey::Layout(sub) => self.collect_reachable(sub, nodes, items),
                    }
                }
            }
            NodeKind::Split { children, .. } => {
                for child in children {
                    self.collect_reachable(child.node, nodes, items);
                }
            }
            NodeKind::Grid { children, .. } => {
                for child in children {
                    self.collect_reachable(*child, nodes, items);
                }
            }
        }
    }

    pub(crate) fn zoom_target_is_valid(&self, surface_id: SurfaceId, target: ZoomTarget) -> bool {
        let Some(surface) = self.surfaces.get(&surface_id) else {
            return false;
        };
        match target {
            ZoomTarget::Node(node_id) => {
                self.has_active_node_item(node_id)
                    && Self::surface_roots(surface).any(|rid| self.root_contains_node(rid, node_id))
            }
            ZoomTarget::Item(item_id) => {
                if self.is_item_hidden(item_id) {
                    return false;
                }
                Self::surface_roots(surface).any(|rid| {
                    self.roots.get(&rid).is_some_and(|r| {
                        self.find_item_in_node(
                            surface_id, rid, None, r.node, item_id, true, None, None,
                        )
                        .is_some()
                    })
                })
            }
            ZoomTarget::Root(root_id) => {
                Self::surface_roots(surface).any(|rid| rid == root_id)
                    && self
                        .roots
                        .get(&root_id)
                        .is_some_and(|r| self.has_active_node_item(r.node))
            }
        }
    }

    fn has_active_node_item(&self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { item } => !self.is_item_hidden(*item),
            NodeKind::Tabs {
                children, selected, ..
            } => match self.active_tab_key(children, *selected) {
                Some(TabKey::Item(_)) => true,
                Some(TabKey::Layout(sub)) => self.has_active_node_item(sub),
                None => false,
            },
            NodeKind::Split { children, .. } => {
                children.iter().any(|c| self.has_active_node_item(c.node))
            }
            NodeKind::Grid { children, .. } => {
                children.iter().any(|&c| self.has_active_node_item(c))
            }
        }
    }

    pub(crate) fn surface_roots(surface: &Surface) -> impl Iterator<Item = RootId> + '_ {
        surface
            .main_root
            .into_iter()
            .chain(surface.edge_docks.values().map(|d| d.root))
            .chain(surface.contained.iter().map(|f| f.root))
    }

    pub(crate) fn root_contains_node(&self, root_id: RootId, target: NodeId) -> bool {
        let Some(root) = self.roots.get(&root_id) else {
            return false;
        };
        self.node_contains_node(root.node, target)
    }

    pub(crate) fn node_contains_node(&self, ancestor: NodeId, target: NodeId) -> bool {
        if ancestor == target {
            return true;
        }
        let Some(node) = self.nodes.get(&ancestor) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => false,
            NodeKind::Tabs { children, .. } => children.iter().any(|entry| match entry.key {
                TabKey::Item(_) => false,
                TabKey::Layout(sub) => self.node_contains_node(sub, target),
            }),
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|c| self.node_contains_node(c.node, target)),
            NodeKind::Grid { children, .. } => {
                children.iter().any(|c| self.node_contains_node(*c, target))
            }
        }
    }

    pub(crate) fn is_item_hidden(&self, item: ItemId) -> bool {
        self.hidden_items.contains(&item) || self.placeholder_hidden_items.contains(&item)
    }

    pub(crate) fn is_tab_key_visible(&self, key: TabKey) -> bool {
        self.is_tab_key_visible_with(key, &|item| self.is_item_hidden(item))
    }

    fn is_tab_key_visible_with(&self, key: TabKey, is_hidden: &impl Fn(ItemId) -> bool) -> bool {
        match key {
            TabKey::Item(item) => !is_hidden(item),
            TabKey::Layout(sub) => self.is_node_visible_with(sub, is_hidden),
        }
    }

    pub(crate) fn active_tab_key(&self, children: &[TabEntry], selected: usize) -> Option<TabKey> {
        children
            .get(selected)
            .filter(|entry| self.is_tab_key_visible(entry.key))
            .or_else(|| {
                children
                    .iter()
                    .find(|entry| self.is_tab_key_visible(entry.key))
            })
            .map(|entry| entry.key)
    }

    pub(crate) fn is_node_visible(&self, node_id: NodeId) -> bool {
        self.is_node_visible_with(node_id, &|item| self.is_item_hidden(item))
    }

    fn is_node_visible_with(&self, node_id: NodeId, is_hidden: &impl Fn(ItemId) -> bool) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { item } => !is_hidden(*item),
            NodeKind::Tabs {
                children, central, ..
            } => {
                (*central && children.is_empty())
                    || children
                        .iter()
                        .any(|e| self.is_tab_key_visible_with(e.key, is_hidden))
            }
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|c| self.is_node_visible_with(c.node, is_hidden)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .any(|&c| self.is_node_visible_with(c, is_hidden)),
        }
    }

    pub(crate) fn node_contains_central(&self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => false,
            NodeKind::Tabs {
                children, central, ..
            } => {
                *central
                    || children.iter().any(|e| match e.key {
                        TabKey::Item(_) => false,
                        TabKey::Layout(sub) => self.node_contains_central(sub),
                    })
            }
            NodeKind::Split { children, .. } => {
                children.iter().any(|c| self.node_contains_central(c.node))
            }
            NodeKind::Grid { children, .. } => {
                children.iter().any(|c| self.node_contains_central(*c))
            }
        }
    }

    /// Collects all items in visual preorder under `node_id` (including hidden and inactive tabs).
    pub(crate) fn collect_node_items(&self, node_id: NodeId, out: &mut Vec<ItemId>) {
        let Some(node) = self.nodes.get(&node_id) else {
            return;
        };
        match &node.kind {
            NodeKind::Pane { item } => out.push(*item),
            NodeKind::Tabs { children, .. } => {
                for entry in children {
                    match entry.key {
                        TabKey::Item(item) => out.push(item),
                        TabKey::Layout(sub) => self.collect_node_items(sub, out),
                    }
                }
            }
            NodeKind::Split { children, .. } => {
                for child in children {
                    self.collect_node_items(child.node, out);
                }
            }
            NodeKind::Grid { children, .. } => {
                for child in children {
                    self.collect_node_items(*child, out);
                }
            }
        }
    }

    /// Collects only currently visible & active items under `node_id`.
    pub(crate) fn collect_active_node_items(&self, node_id: NodeId, out: &mut Vec<ItemId>) {
        let Some(node) = self.nodes.get(&node_id) else {
            return;
        };
        match &node.kind {
            NodeKind::Pane { item } => {
                if !self.is_item_hidden(*item) {
                    out.push(*item);
                }
            }
            NodeKind::Tabs {
                children, selected, ..
            } => {
                if let Some(key) = self.active_tab_key(children, *selected) {
                    match key {
                        TabKey::Item(item) => out.push(item),
                        TabKey::Layout(sub) => self.collect_active_node_items(sub, out),
                    }
                }
            }
            NodeKind::Split { children, .. } => {
                for child in children {
                    self.collect_active_node_items(child.node, out);
                }
            }
            NodeKind::Grid { children, .. } => {
                for child in children {
                    self.collect_active_node_items(*child, out);
                }
            }
        }
    }

    pub(crate) fn collect_focusable_tabs(&self, node_id: NodeId, out: &mut Vec<NodeId>) {
        let Some(node) = self.nodes.get(&node_id) else {
            return;
        };
        match &node.kind {
            NodeKind::Pane { .. } => {}
            NodeKind::Tabs {
                children, selected, ..
            } => {
                if let Some(key) = self.active_tab_key(children, *selected) {
                    out.push(node_id);
                    if let TabKey::Layout(sub) = key {
                        self.collect_focusable_tabs(sub, out);
                    }
                }
            }
            NodeKind::Split { children, .. } => {
                for child in children {
                    self.collect_focusable_tabs(child.node, out);
                }
            }
            NodeKind::Grid { children, .. } => {
                for &child in children {
                    self.collect_focusable_tabs(child, out);
                }
            }
        }
    }

    pub(crate) fn all_items(&self) -> Vec<ItemId> {
        let mut out = Vec::new();
        for surface in self.surfaces.values() {
            for rid in Self::surface_roots(surface) {
                if let Some(root) = self.roots.get(&rid) {
                    self.collect_node_items(root.node, &mut out);
                }
            }
        }
        out
    }

    pub(crate) fn active_items_on_surface(&self, surface_id: SurfaceId) -> Vec<ItemId> {
        let mut out = Vec::new();
        let Some(surface) = self.surfaces.get(&surface_id) else {
            return out;
        };
        if let Some(zoom) = surface.zoomed {
            match zoom {
                ZoomTarget::Node(nid) => self.collect_active_node_items(nid, &mut out),
                ZoomTarget::Item(item) => {
                    if self.zoom_target_is_valid(surface_id, ZoomTarget::Item(item)) {
                        out.push(item);
                    }
                }
                ZoomTarget::Root(rid) => {
                    if let Some(root) = self.roots.get(&rid) {
                        self.collect_active_node_items(root.node, &mut out);
                    }
                }
            }
            return out;
        }
        for dock in surface.edge_docks.values() {
            if dock.open
                && let Some(root) = self.roots.get(&dock.root)
            {
                self.collect_active_node_items(root.node, &mut out);
            }
        }
        if let Some(main_rid) = surface.main_root
            && let Some(root) = self.roots.get(&main_rid)
        {
            self.collect_active_node_items(root.node, &mut out);
        }
        for fl in &surface.contained {
            if let Some(root) = self.roots.get(&fl.root) {
                self.collect_active_node_items(root.node, &mut out);
            }
        }
        out
    }

    /// Finds the exact location and active status of `item`.
    ///
    /// `active` matches `active_items_on_surface` and `solve_surface` identically, including when zoomed.
    pub(crate) fn item_location(&self, target: ItemId) -> Option<ItemLocation> {
        for surface in self.surfaces.values() {
            let zoom_node = match surface.zoomed {
                Some(ZoomTarget::Node(zn)) => Some(zn),
                _ => None,
            };
            let zoom_item = match surface.zoomed {
                Some(ZoomTarget::Item(zi)) => Some(zi),
                _ => None,
            };
            let root_active = |rid: RootId, default_open: bool| -> bool {
                match surface.zoomed {
                    None => default_open,
                    Some(ZoomTarget::Root(zr)) => zr == rid,
                    Some(ZoomTarget::Node(_) | ZoomTarget::Item(_)) => false,
                }
            };
            // Main root
            if let Some(rid) = surface.main_root
                && let Some(root) = self.roots.get(&rid)
                && let Some(loc) = self.find_item_in_node(
                    surface.id,
                    rid,
                    None,
                    root.node,
                    target,
                    root_active(rid, true),
                    zoom_node,
                    zoom_item,
                )
            {
                return Some(loc);
            }
            // Edge docks
            for dock in surface.edge_docks.values() {
                if let Some(root) = self.roots.get(&dock.root)
                    && let Some(loc) = self.find_item_in_node(
                        surface.id,
                        dock.root,
                        None,
                        root.node,
                        target,
                        root_active(dock.root, dock.open),
                        zoom_node,
                        zoom_item,
                    )
                {
                    return Some(loc);
                }
            }
            // Contained floats
            for fl in &surface.contained {
                if let Some(root) = self.roots.get(&fl.root)
                    && let Some(loc) = self.find_item_in_node(
                        surface.id,
                        fl.root,
                        Some(fl.id),
                        root.node,
                        target,
                        root_active(fl.root, true),
                        zoom_node,
                        zoom_item,
                    )
                {
                    return Some(loc);
                }
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn find_item_in_node(
        &self,
        surface: SurfaceId,
        root: RootId,
        floating: Option<FloatingId>,
        node_id: NodeId,
        target: ItemId,
        branch_active: bool,
        zoom_node: Option<NodeId>,
        zoom_item: Option<ItemId>,
    ) -> Option<ItemLocation> {
        let node = self.nodes.get(&node_id)?;
        let visible = !self.is_item_hidden(target);
        // Entering the zoomed node activates presentation for it and its active descendants,
        // matching `active_items_on_surface` and `solve_surface`.
        let effective_active = if zoom_node == Some(node_id) {
            true
        } else {
            branch_active
        };
        let child_zoom = if zoom_node == Some(node_id) {
            None
        } else {
            zoom_node
        };
        match &node.kind {
            NodeKind::Pane { item } if *item == target => Some(ItemLocation {
                surface,
                root,
                floating,
                node: node_id,
                tab_index: None,
                visible,
                active: visible && (zoom_item == Some(target) || effective_active),
            }),
            NodeKind::Pane { .. } => None,
            NodeKind::Tabs {
                children, selected, ..
            } => {
                let effective_sel = self.active_tab_key(children, *selected);
                for (idx, entry) in children.iter().enumerate() {
                    let is_selected = effective_sel == Some(entry.key);
                    match entry.key {
                        TabKey::Item(item) if item == target => {
                            return Some(ItemLocation {
                                surface,
                                root,
                                floating,
                                node: node_id,
                                tab_index: Some(idx),
                                visible,
                                active: visible
                                    && (zoom_item == Some(target)
                                        || (effective_active && is_selected)),
                            });
                        }
                        TabKey::Layout(sub) => {
                            if let Some(loc) = self.find_item_in_node(
                                surface,
                                root,
                                floating,
                                sub,
                                target,
                                effective_active && is_selected,
                                child_zoom,
                                zoom_item,
                            ) {
                                return Some(loc);
                            }
                        }
                        TabKey::Item(_) => {}
                    }
                }
                None
            }
            NodeKind::Split { children, .. } => children.iter().find_map(|c| {
                self.find_item_in_node(
                    surface,
                    root,
                    floating,
                    c.node,
                    target,
                    effective_active,
                    child_zoom,
                    zoom_item,
                )
            }),
            NodeKind::Grid { children, .. } => children.iter().find_map(|c| {
                self.find_item_in_node(
                    surface,
                    root,
                    floating,
                    *c,
                    target,
                    effective_active,
                    child_zoom,
                    zoom_item,
                )
            }),
        }
    }

    pub(crate) fn find_surface_and_root_of_node(
        &self,
        target: NodeId,
    ) -> Option<(SurfaceId, RootId)> {
        for surface in self.surfaces.values() {
            for rid in Self::surface_roots(surface) {
                if self.root_contains_node(rid, target) {
                    return Some((surface.id, rid));
                }
            }
        }
        None
    }

    pub(crate) fn parent_node(&self, child: NodeId) -> Option<NodeId> {
        self.nodes.values().find_map(|node| {
            let is_parent = match &node.kind {
                NodeKind::Pane { .. } => false,
                NodeKind::Tabs { children, .. } => children
                    .iter()
                    .any(|entry| entry.key == TabKey::Layout(child)),
                NodeKind::Split { children, .. } => {
                    children.iter().any(|entry| entry.node == child)
                }
                NodeKind::Grid { children, .. } => children.contains(&child),
            };
            is_parent.then_some(node.id)
        })
    }

    pub(crate) fn tabs_members(&self, node_id: NodeId) -> Option<Vec<TabMemberInfo>> {
        let NodeKind::Tabs {
            children, selected, ..
        } = &self.nodes.get(&node_id)?.kind
        else {
            return None;
        };
        let active = self.active_tab_key(children, *selected);
        Some(
            children
                .iter()
                .map(|entry| TabMemberInfo {
                    key: entry.key,
                    item: entry.key.item(),
                    layout_title: entry.layout_title.clone(),
                    visible: self.is_tab_key_visible(entry.key),
                    selected: active == Some(entry.key),
                })
                .collect(),
        )
    }

    /// Selects a direct tab by [`TabKey`] inside `tabs_node`, updating MRU.
    pub(crate) fn select_tab(&mut self, tabs_node: NodeId, key: TabKey) -> Result<bool, DockError> {
        if !self.is_tab_key_visible(key) {
            if let TabKey::Item(item) = key {
                return Err(DockError::ItemHidden(item));
            }
            return Err(DockError::InvalidLayout("target layout tab is hidden"));
        }
        let Some(node) = self.nodes.get_mut(&tabs_node) else {
            return Err(DockError::UnknownNode(tabs_node));
        };
        let NodeKind::Tabs {
            children,
            selected,
            mru,
            ..
        } = &mut node.kind
        else {
            return Err(DockError::InvalidLayout(
                "target node is not a Tabs container",
            ));
        };
        let Some(idx) = children.iter().position(|e| e.key == key) else {
            return Err(DockError::InvalidLayout(
                "tab key not found in Tabs container",
            ));
        };
        let changed = *selected != idx;
        *selected = idx;
        mru.retain(|k| *k != key);
        mru.insert(0, key);
        Ok(changed)
    }

    /// Atomically activates every enclosing layout tab and opens an enclosing edge dock so `item` becomes visible.
    pub(crate) fn activate_item(&mut self, item: ItemId) -> Result<bool, DockError> {
        if self.is_item_hidden(item) {
            return Err(DockError::ItemHidden(item));
        }
        let Some(loc) = self.item_location(item) else {
            return Err(DockError::UnknownItem(item));
        };
        let mut changed = false;
        // Open enclosing edge dock if item resides in a collapsed drawer.
        if let Some(surface) = self.surfaces.get_mut(&loc.surface) {
            for dock in surface.edge_docks.values_mut() {
                if dock.root == loc.root && !dock.open {
                    dock.open = true;
                    changed = true;
                }
            }
        }
        // Walk from root down to `item`, selecting every ancestor Tabs container along the path.
        if let Some(root_node) = self.roots.get(&loc.root).map(|r| r.node) {
            changed |= self.activate_path(root_node, item);
        }
        Ok(changed)
    }

    fn activate_path(&mut self, node_id: NodeId, target: ItemId) -> bool {
        let Some(kind) = self.nodes.get(&node_id).map(|n| n.kind.clone()) else {
            return false;
        };
        match kind {
            NodeKind::Pane { .. } => false,
            NodeKind::Tabs {
                children, selected, ..
            } => {
                for (idx, entry) in children.iter().enumerate() {
                    let matched = match entry.key {
                        TabKey::Item(item) => item == target,
                        TabKey::Layout(sub) => {
                            let mut items = Vec::new();
                            self.collect_node_items(sub, &mut items);
                            items.contains(&target)
                        }
                    };
                    if matched {
                        let mut changed = false;
                        if selected != idx
                            && let Some(Node {
                                kind:
                                    NodeKind::Tabs {
                                        selected: sel, mru, ..
                                    },
                                ..
                            }) = self.nodes.get_mut(&node_id)
                        {
                            *sel = idx;
                            mru.retain(|k| *k != entry.key);
                            mru.insert(0, entry.key);
                            changed = true;
                        }
                        if let TabKey::Layout(sub) = entry.key {
                            changed |= self.activate_path(sub, target);
                        }
                        return changed;
                    }
                }
                false
            }
            NodeKind::Split { children, .. } => {
                let mut changed = false;
                for c in children {
                    changed |= self.activate_path(c.node, target);
                }
                changed
            }
            NodeKind::Grid { children, .. } => {
                let mut changed = false;
                for c in children {
                    changed |= self.activate_path(c, target);
                }
                changed
            }
        }
    }

    /// Reorders a direct tab inside a `Tabs` container to `new_index`.
    pub(crate) fn reorder_tab(
        &mut self,
        tabs_node: NodeId,
        key: TabKey,
        new_index: usize,
    ) -> Result<bool, DockError> {
        let Some(node) = self.nodes.get_mut(&tabs_node) else {
            return Err(DockError::UnknownNode(tabs_node));
        };
        let NodeKind::Tabs {
            children, selected, ..
        } = &mut node.kind
        else {
            return Err(DockError::InvalidLayout(
                "target node is not a Tabs container",
            ));
        };
        let Some(old_index) = children.iter().position(|e| e.key == key) else {
            return Err(DockError::InvalidLayout(
                "tab key not found in Tabs container",
            ));
        };
        let clamped = new_index.min(children.len().saturating_sub(1));
        if old_index == clamped {
            return Ok(false);
        }
        let selected_key = children.get(*selected).map(|e| e.key);
        let entry = children.remove(old_index);
        children.insert(clamped, entry);
        if let Some(sk) = selected_key
            && let Some(new_sel) = children.iter().position(|e| e.key == sk)
        {
            *selected = new_sel;
        }
        Ok(true)
    }

    /// Detaches an item from its current container without normalizing yet, returning its detached [`NodeId`] (a `Pane` or removed `TabEntry`).
    pub(crate) fn detach_tab_key(
        &mut self,
        key: TabKey,
    ) -> Result<(NodeId, Option<String>), DockError> {
        match key {
            TabKey::Item(item) => {
                let Some(loc) = self.item_location(item) else {
                    return Err(DockError::UnknownItem(item));
                };
                if let Some(Node {
                    kind:
                        NodeKind::Tabs {
                            children,
                            selected,
                            mru,
                            ..
                        },
                    ..
                }) = self.nodes.get_mut(&loc.node)
                    && let Some(idx) = children.iter().position(|e| e.key == TabKey::Item(item))
                {
                    let prev_selected = children.get(*selected).map(|e| e.key);
                    let removed = children.remove(idx);
                    mru.retain(|k| *k != TabKey::Item(item));
                    restore_selected_after_removal(children, selected, mru, prev_selected);
                    let new_pane = self.alloc_node_id()?;
                    self.nodes.insert(
                        new_pane,
                        Node {
                            id: new_pane,
                            kind: NodeKind::Pane { item },
                        },
                    );
                    return Ok((new_pane, removed.layout_title));
                }
                // Bare Pane: replace it in its parent/root by detaching the node itself.
                let pane_node = loc.node;
                self.detach_node_from_parent(pane_node)?;
                Ok((pane_node, None))
            }
            TabKey::Layout(sub_node) => {
                if !self.nodes.contains_key(&sub_node) {
                    return Err(DockError::UnknownNode(sub_node));
                }
                let fallback_title = self
                    .nodes
                    .get(&sub_node)
                    .map(|n| default_layout_title(&n.kind).to_owned());
                let mut title = None;
                for node in self.nodes.values_mut() {
                    if let NodeKind::Tabs {
                        children,
                        selected,
                        mru,
                        ..
                    } = &mut node.kind
                        && let Some(idx) = children
                            .iter()
                            .position(|e| e.key == TabKey::Layout(sub_node))
                    {
                        let prev_selected = children.get(*selected).map(|e| e.key);
                        let removed = children.remove(idx);
                        title = removed.layout_title.or(fallback_title);
                        mru.retain(|k| *k != TabKey::Layout(sub_node));
                        restore_selected_after_removal(children, selected, mru, prev_selected);
                        return Ok((sub_node, title));
                    }
                }
                self.detach_node_from_parent(sub_node)?;
                Ok((sub_node, title.or(fallback_title)))
            }
        }
    }

    /// Detaches a complete container node from its parent or owning root (without deleting its descendants).
    pub(crate) fn detach_node_from_parent(&mut self, target: NodeId) -> Result<(), DockError> {
        // Check if it is a root's top node.
        let matching_roots: Vec<RootId> = self
            .roots
            .values()
            .filter(|r| r.node == target)
            .map(|r| r.id)
            .collect();
        for rid in matching_roots {
            // Replace with an empty non-central Tabs placeholder so normalize() retires the root cleanly.
            let placeholder = self.alloc_node_id()?;
            self.nodes.insert(
                placeholder,
                Node {
                    id: placeholder,
                    kind: NodeKind::Tabs {
                        children: Vec::new(),
                        selected: 0,
                        mru: Vec::new(),
                        central: false,
                    },
                },
            );
            if let Some(root) = self.roots.get_mut(&rid) {
                root.node = placeholder;
            }
        }
        self.unlink_child(target)
    }

    fn unlink_child(&mut self, target: NodeId) -> Result<(), DockError> {
        let Some(parent) = self
            .parent_node(target)
            .and_then(|id| self.nodes.get_mut(&id))
        else {
            return Ok(());
        };
        let parent_id = parent.id;
        match &mut parent.kind {
            NodeKind::Split { children, .. } => {
                children.retain(|c| c.node != target);
            }
            NodeKind::Grid {
                shape,
                row_weights,
                col_weights,
                children,
            } => {
                let shape = *shape;
                let row_weights = row_weights.clone();
                let col_weights = col_weights.clone();
                let slots: Vec<_> = children
                    .iter()
                    .map(|&child| (child != target).then_some(child))
                    .collect();
                if let Some(sole) =
                    self.compact_grid_slots(parent_id, shape, row_weights, col_weights, &slots)?
                    && sole != parent_id
                {
                    self.replace_child_link(parent_id, sole);
                }
            }
            NodeKind::Tabs {
                children,
                selected,
                mru,
                ..
            } => {
                let prev_selected = children.get(*selected).map(|e| e.key);
                children.retain(|e| e.key != TabKey::Layout(target));
                mru.retain(|k| *k != TabKey::Layout(target));
                restore_selected_after_removal(children, selected, mru, prev_selected);
            }
            NodeKind::Pane { .. } => {}
        }
        Ok(())
    }

    /// Atomically swaps the parent positions of two non-overlapping nodes `a` and `b`,
    /// preserving all split/grid weights and panel identities.
    pub(crate) fn swap_nodes(&mut self, a: NodeId, b: NodeId) -> Result<(), DockError> {
        if !self.nodes.contains_key(&a) || self.find_surface_and_root_of_node(a).is_none() {
            return Err(DockError::UnknownNode(a));
        }
        if !self.nodes.contains_key(&b) || self.find_surface_and_root_of_node(b).is_none() {
            return Err(DockError::UnknownNode(b));
        }
        if a == b {
            return Ok(());
        }
        if self.node_contains_node(a, b) || self.node_contains_node(b, a) {
            return Err(DockError::InvalidMove(
                "cannot swap a node with its own ancestor or descendant",
            ));
        }
        for root in self.roots.values_mut() {
            if root.node == a {
                root.node = b;
            } else if root.node == b {
                root.node = a;
            }
        }
        for node in self.nodes.values_mut() {
            match &mut node.kind {
                NodeKind::Split { children, .. } => {
                    for c in children.iter_mut() {
                        if c.node == a {
                            c.node = b;
                        } else if c.node == b {
                            c.node = a;
                        }
                    }
                }
                NodeKind::Grid { children, .. } => {
                    for c in children.iter_mut() {
                        if *c == a {
                            *c = b;
                        } else if *c == b {
                            *c = a;
                        }
                    }
                }
                NodeKind::Tabs { children, mru, .. } => {
                    for e in children.iter_mut() {
                        if e.key == TabKey::Layout(a) {
                            e.key = TabKey::Layout(b);
                        } else if e.key == TabKey::Layout(b) {
                            e.key = TabKey::Layout(a);
                        }
                    }
                    for k in mru.iter_mut() {
                        if *k == TabKey::Layout(a) {
                            *k = TabKey::Layout(b);
                        } else if *k == TabKey::Layout(b) {
                            *k = TabKey::Layout(a);
                        }
                    }
                }
                NodeKind::Pane { .. } => {}
            }
        }
        Ok(())
    }

    /// Replaces `old_child` with `new_child` in whichever parent container or root directly owns `old_child`.
    pub(crate) fn replace_child_link(&mut self, old_child: NodeId, new_child: NodeId) {
        for root in self.roots.values_mut() {
            if root.node == old_child {
                root.node = new_child;
            }
        }
        for node in self.nodes.values_mut() {
            if node.id == new_child {
                continue;
            }
            match &mut node.kind {
                NodeKind::Split { children, .. } => {
                    for c in children.iter_mut() {
                        if c.node == old_child {
                            c.node = new_child;
                        }
                    }
                }
                NodeKind::Grid { children, .. } => {
                    for c in children.iter_mut() {
                        if *c == old_child {
                            *c = new_child;
                        }
                    }
                }
                NodeKind::Tabs { children, mru, .. } => {
                    for e in children.iter_mut() {
                        if e.key == TabKey::Layout(old_child) {
                            e.key = TabKey::Layout(new_child);
                        }
                    }
                    for k in mru.iter_mut() {
                        if *k == TabKey::Layout(old_child) {
                            *k = TabKey::Layout(new_child);
                        }
                    }
                }
                NodeKind::Pane { .. } => {}
            }
        }
    }

    /// Unlinks one item. The caller normalizes the tree after all removals.
    pub(crate) fn remove_item(&mut self, item: ItemId) -> Result<(), DockError> {
        let Some(loc) = self.item_location(item) else {
            return Err(DockError::UnknownItem(item));
        };
        if let Some(Node {
            kind:
                NodeKind::Tabs {
                    children,
                    selected,
                    mru,
                    ..
                },
            ..
        }) = self.nodes.get_mut(&loc.node)
        {
            let prev_selected = children.get(*selected).map(|e| e.key);
            children.retain(|e| e.key != TabKey::Item(item));
            mru.retain(|k| *k != TabKey::Item(item));
            restore_selected_after_removal(children, selected, mru, prev_selected);
        } else {
            // Keep vacated slots until normalization can compact the entire close batch together.
            self.nodes.remove(&loc.node);
        }
        self.hidden_items.remove(&item);
        self.placeholder_hidden_items.remove(&item);
        self.item_generations.remove(&item);
        Ok(())
    }

    /// Inserts a detached `payload_node` into `target_node` at `zone` (or `tab_index` when merging into `Tabs`).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn dock_node_into_target(
        &mut self,
        payload_node: NodeId,
        layout_title: Option<String>,
        target_node: NodeId,
        zone: DropZone,
        tab_index: Option<usize>,
        merge_tabs_children: bool,
        wrap_pane_in_tabs: bool,
    ) -> Result<(), DockError> {
        if !self.nodes.contains_key(&target_node)
            || self.find_surface_and_root_of_node(target_node).is_none()
        {
            return Err(DockError::UnknownNode(target_node));
        }
        if self.node_contains_node(payload_node, target_node) {
            return Err(DockError::InvalidMove("cannot dock a node into itself"));
        }
        match zone {
            DropZone::Center => {
                let target_kind = self
                    .nodes
                    .get(&target_node)
                    .ok_or(DockError::UnknownNode(target_node))?
                    .kind
                    .clone();
                match target_kind {
                    NodeKind::Tabs { .. } => {
                        let entries_to_add = self.node_to_tab_entries(
                            payload_node,
                            layout_title,
                            merge_tabs_children,
                        );
                        if let Some(Node {
                            kind:
                                NodeKind::Tabs {
                                    children,
                                    selected,
                                    mru,
                                    ..
                                },
                            ..
                        }) = self.nodes.get_mut(&target_node)
                        {
                            let base = tab_index.unwrap_or(children.len()).min(children.len());
                            let mut last_key = None;
                            for (offset, entry) in entries_to_add.into_iter().enumerate() {
                                last_key = Some(entry.key);
                                children.insert(base + offset, entry);
                            }
                            if let Some(sel_key) = last_key {
                                if let Some(pos) = children.iter().position(|e| e.key == sel_key) {
                                    *selected = pos;
                                }
                                mru.retain(|k| *k != sel_key);
                                mru.insert(0, sel_key);
                            }
                        }
                    }
                    NodeKind::Pane { item: target_item } => {
                        let mut entries = vec![TabEntry {
                            key: TabKey::Item(target_item),
                            layout_title: None,
                        }];
                        let added = self.node_to_tab_entries(
                            payload_node,
                            layout_title,
                            merge_tabs_children,
                        );
                        let last_key = added.last().map(|e| e.key);
                        entries.extend(added);
                        let selected = last_key
                            .and_then(|k| entries.iter().position(|e| e.key == k))
                            .unwrap_or(0);
                        let mut mru: Vec<TabKey> = entries.iter().map(|e| e.key).collect();
                        if let Some(k) = last_key {
                            mru.retain(|x| *x != k);
                            mru.insert(0, k);
                        }
                        let new_tabs = self.alloc_node_id()?;
                        self.nodes.insert(
                            new_tabs,
                            Node {
                                id: new_tabs,
                                kind: NodeKind::Tabs {
                                    children: entries,
                                    selected,
                                    mru,
                                    central: false,
                                },
                            },
                        );
                        self.replace_child_link(target_node, new_tabs);
                    }
                    NodeKind::Grid {
                        shape, children, ..
                    } => {
                        if !shape.has_room(children.len()) {
                            return Err(DockError::InvalidMove("grid has no empty cell"));
                        }
                        let placed_payload = if wrap_pane_in_tabs
                            && matches!(
                                self.nodes.get(&payload_node).map(|node| &node.kind),
                                Some(NodeKind::Pane { .. })
                            ) {
                            self.ensure_dockable_split_child(payload_node, layout_title)?
                        } else {
                            payload_node
                        };
                        if let Some(Node {
                            kind: NodeKind::Grid { children, .. },
                            ..
                        }) = self.nodes.get_mut(&target_node)
                        {
                            children.push(placed_payload);
                        }
                    }
                    NodeKind::Split { .. } => {
                        return Err(DockError::InvalidMove(
                            "center drop requires a Tabs, Pane, or Grid target",
                        ));
                    }
                }
            }
            DropZone::Left | DropZone::Right | DropZone::Top | DropZone::Bottom => {
                let axis = match zone {
                    DropZone::Left | DropZone::Right => Axis::Horizontal,
                    DropZone::Top | DropZone::Bottom => Axis::Vertical,
                    DropZone::Center => unreachable!(),
                };
                let before = matches!(zone, DropZone::Left | DropZone::Top);
                let placed_payload = if wrap_pane_in_tabs {
                    self.ensure_dockable_split_child(payload_node, layout_title)?
                } else {
                    payload_node
                };
                let split_id = self.alloc_node_id()?;
                let children = if before {
                    vec![
                        SplitChild {
                            node: placed_payload,
                            weight: 0.5,
                        },
                        SplitChild {
                            node: target_node,
                            weight: 0.5,
                        },
                    ]
                } else {
                    vec![
                        SplitChild {
                            node: target_node,
                            weight: 0.5,
                        },
                        SplitChild {
                            node: placed_payload,
                            weight: 0.5,
                        },
                    ]
                };
                self.nodes.insert(
                    split_id,
                    Node {
                        id: split_id,
                        kind: NodeKind::Split { axis, children },
                    },
                );
                self.replace_child_link(target_node, split_id);
            }
        }
        Ok(())
    }

    /// Splits a root's top node on its outer edge (`side`).
    pub(crate) fn dock_node_at_root_edge(
        &mut self,
        payload_node: NodeId,
        layout_title: Option<String>,
        root_id: RootId,
        side: DockSide,
        wrap_pane_in_tabs: bool,
    ) -> Result<(), DockError> {
        let root_node = self
            .roots
            .get(&root_id)
            .ok_or(DockError::UnknownRoot(root_id))?
            .node;
        if self.node_contains_node(payload_node, root_node) {
            return Err(DockError::InvalidMove("cannot dock a root into itself"));
        }
        let placed = if wrap_pane_in_tabs {
            self.ensure_dockable_split_child(payload_node, layout_title)?
        } else {
            payload_node
        };
        let axis = side.axis();
        let before = matches!(side, DockSide::Left | DockSide::Top);
        let split_id = self.alloc_node_id()?;
        let children = if before {
            vec![
                SplitChild {
                    node: placed,
                    weight: 0.25,
                },
                SplitChild {
                    node: root_node,
                    weight: 0.75,
                },
            ]
        } else {
            vec![
                SplitChild {
                    node: root_node,
                    weight: 0.75,
                },
                SplitChild {
                    node: placed,
                    weight: 0.25,
                },
            ]
        };
        self.nodes.insert(
            split_id,
            Node {
                id: split_id,
                kind: NodeKind::Split { axis, children },
            },
        );
        if let Some(root) = self.roots.get_mut(&root_id) {
            root.node = split_id;
        }
        Ok(())
    }

    pub(crate) fn has_bare_pane_outside_tabs(&self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(&node_id) else {
            return false;
        };
        match &node.kind {
            NodeKind::Pane { .. } => true,
            NodeKind::Tabs { .. } => false,
            NodeKind::Split { children, .. } => children
                .iter()
                .any(|child| self.has_bare_pane_outside_tabs(child.node)),
            NodeKind::Grid { children, .. } => children
                .iter()
                .any(|&child| self.has_bare_pane_outside_tabs(child)),
        }
    }

    /// Returns `title` as a nested layout-tab title only when `node` is a composite layout
    /// rather than a bare single-item `Pane` root whose `DockRoot::title` is merely window chrome.
    pub(crate) fn layout_title_for_root_payload(
        &self,
        node: NodeId,
        title: Option<String>,
    ) -> Option<String> {
        if matches!(
            self.nodes.get(&node).map(|n| &n.kind),
            Some(NodeKind::Pane { .. })
        ) {
            None
        } else {
            title
        }
    }

    pub(crate) fn ensure_dockable_split_child(
        &mut self,
        node_id: NodeId,
        layout_title: Option<String>,
    ) -> Result<NodeId, DockError> {
        let layout_title = layout_title.filter(|t| !t.trim().is_empty());
        let (key, title) = match self.nodes.get(&node_id).map(|n| &n.kind) {
            Some(NodeKind::Pane { item }) if layout_title.is_none() => (TabKey::Item(*item), None),
            Some(NodeKind::Pane { .. }) => (TabKey::Layout(node_id), layout_title),
            Some(kind @ (NodeKind::Split { .. } | NodeKind::Grid { .. })) => {
                let title = layout_title.or_else(|| {
                    self.has_bare_pane_outside_tabs(node_id)
                        .then(|| default_layout_title(kind).to_owned())
                });
                if title.is_none() {
                    return Ok(node_id);
                }
                (TabKey::Layout(node_id), title)
            }
            _ => return Ok(node_id),
        };
        let tabs_id = self.alloc_node_id()?;
        self.nodes.insert(
            tabs_id,
            Node {
                id: tabs_id,
                kind: NodeKind::Tabs {
                    children: vec![TabEntry {
                        key,
                        layout_title: title,
                    }],
                    selected: 0,
                    mru: vec![key],
                    central: false,
                },
            },
        );
        if matches!(key, TabKey::Item(_)) {
            self.nodes.remove(&node_id);
        }
        Ok(tabs_id)
    }

    fn node_to_tab_entries(
        &mut self,
        node_id: NodeId,
        layout_title: Option<String>,
        merge_tabs_children: bool,
    ) -> Vec<TabEntry> {
        let Some(kind) = self.nodes.get(&node_id).map(|n| n.kind.clone()) else {
            return Vec::new();
        };
        let layout_title = layout_title.filter(|t| !t.trim().is_empty());
        match kind {
            NodeKind::Pane { item } if layout_title.is_none() => {
                self.nodes.remove(&node_id);
                vec![TabEntry {
                    key: TabKey::Item(item),
                    layout_title: None,
                }]
            }
            NodeKind::Tabs { children, .. } if merge_tabs_children => {
                self.nodes.remove(&node_id);
                children
            }
            NodeKind::Pane { .. }
            | NodeKind::Tabs { .. }
            | NodeKind::Split { .. }
            | NodeKind::Grid { .. } => {
                let fallback = default_layout_title(&kind);
                let title = layout_title.unwrap_or_else(|| fallback.to_owned());
                vec![TabEntry {
                    key: TabKey::Layout(node_id),
                    layout_title: Some(title),
                }]
            }
        }
    }
}

fn restore_selected_after_removal(
    children: &[TabEntry],
    selected: &mut usize,
    mru: &[TabKey],
    prev_selected: Option<TabKey>,
) {
    if children.is_empty() {
        *selected = 0;
        return;
    }
    if let Some(prev) = prev_selected
        && let Some(pos) = children.iter().position(|e| e.key == prev)
    {
        *selected = pos;
        return;
    }
    if let Some(mru_key) = mru
        .iter()
        .copied()
        .find(|k| children.iter().any(|e| e.key == *k))
        && let Some(pos) = children.iter().position(|e| e.key == mru_key)
    {
        *selected = pos;
        return;
    }
    if *selected >= children.len() {
        *selected = children.len() - 1;
    }
}

fn normalized_grid_weights(
    weights: &[f64],
    tracks: impl ExactSizeIterator<Item = usize> + Clone,
) -> Vec<f64> {
    let count = tracks.len();
    let weights = tracks.map(|track| weights.get(track).copied().unwrap_or(1.0));
    let sum = scaled_sum(weights.clone());
    weights
        .map(|weight| weight_share(weight, sum, count).max(f64::from_bits(1)))
        .collect()
}

pub(crate) fn normalize_split_weights(children: &mut [SplitChild]) {
    let sum = scaled_sum(children.iter().map(|c| c.weight));
    let count = children.len();
    for child in children {
        // An extreme ratio can underflow, but a split still needs positive weights.
        child.weight = weight_share(child.weight, sum, count).max(f64::from_bits(1));
    }
}

fn default_layout_title(kind: &NodeKind) -> &'static str {
    match kind {
        NodeKind::Split { .. } => "Split",
        NodeKind::Grid { .. } => "Grid",
        NodeKind::Tabs { .. } => "Tabs",
        NodeKind::Pane { .. } => "Pane",
    }
}
