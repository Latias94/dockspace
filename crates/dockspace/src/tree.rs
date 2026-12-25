//! Canonical composable docking ownership tree, structural commands, and normalization.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::DockError;
use crate::geometry::{Axis, DockSide, LogicalRect};
use crate::ids::{FloatingId, ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::model::{
    DockLayout, DockNode, DockRoot, DockSurface, EdgeDockSpec, FloatingSpec, GridShape,
    RootAllocation, SurfaceKind, TabDecl, ViewportPlacement, ZoomTarget,
};

pub(crate) mod grid;
mod mutations;
mod normalize;
mod queries;

#[cfg(feature = "serde")]
pub(crate) use grid::{CompactedGrid, compact_grid};
pub(crate) use normalize::normalize_split_weights;

/// One direct tab entry stored inside a [`NodeKind::Tabs`] container.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TabEntry {
    pub(crate) key: TabKey,
    pub(crate) layout_title: Option<String>,
    pub(crate) pinned: bool,
}

/// Number of leading pinned entries in a partitioned tab slice.
pub(crate) fn pinned_prefix_len(children: &[TabEntry]) -> usize {
    children.iter().take_while(|entry| entry.pinned).count()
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
    pub(crate) mode: crate::EdgeDockMode,
    pub(crate) allow_mode_change: bool,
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

impl EdgeDock {
    pub(crate) fn can_change_mode(&self, policy: &crate::DockPolicy) -> bool {
        self.allow_mode_change && !policy.locked
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DockReturnAnchor {
    pub(crate) surface: SurfaceId,
    pub(crate) root: RootId,
    pub(crate) tabs: NodeId,
    pub(crate) edge_side: Option<DockSide>,
    pub(crate) insertion_index: usize,
}

/// One contained floating presentation inside a logical surface.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ContainedFloating {
    pub(crate) work_rect: Option<LogicalRect>,
    pub(crate) dock_return: Option<DockReturnAnchor>,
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
                let clamped_size = dock_decl.clamped_size();
                max_external_id = max_external_id.max(dock_decl.root.id.get());
                let root_id = tree.insert_root_decl(dock_decl.root, &mut seen_items)?;
                edge_docks.insert(
                    dock_decl.side,
                    EdgeDock {
                        mode: dock_decl.mode,
                        allow_mode_change: dock_decl.allow_mode_change,
                        side: dock_decl.side,
                        root: root_id,
                        open: dock_decl.open,
                        collapsible: dock_decl.collapsible,
                        size: clamped_size,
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
                    work_rect: float_decl.work_rect,
                    dock_return: None,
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
                        mode: dock.mode,
                        allow_mode_change: dock.allow_mode_change,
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
                        work_rect: fl.work_rect,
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
            } => {
                let mut tabs = Vec::with_capacity(children.len());
                let mut pinned_count = 0;
                for entry in children {
                    let decl = match entry.key {
                        TabKey::Item(item) => Some(TabDecl::Item(item)),
                        TabKey::Layout(sub) => Some(TabDecl::Layout {
                            title: entry.layout_title.clone().unwrap_or_default(),
                            node: Box::new(self.export_node(sub)?),
                        }),
                    };
                    if let Some(decl) = decl {
                        if entry.pinned {
                            pinned_count += 1;
                        }
                        tabs.push(decl);
                    }
                }
                DockNode::Tabs {
                    tabs,
                    selected: *selected,
                    central: *central,
                    pinned_count,
                }
            }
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
                pinned_count,
            } => {
                if tabs.is_empty() && !central {
                    return Err(DockError::InvalidLayout(
                        "non-central tabs container cannot be empty",
                    ));
                }
                let clamped_pinned = pinned_count.min(tabs.len());
                let mut entries = Vec::with_capacity(tabs.len());
                for (idx, tab) in tabs.into_iter().enumerate() {
                    let pinned = idx < clamped_pinned;
                    match tab {
                        TabDecl::Item(item) => {
                            if !seen_items.insert(item) {
                                return Err(DockError::DuplicateItem(item));
                            }
                            self.register_item_generation(item);
                            entries.push(TabEntry {
                                key: TabKey::Item(item),
                                layout_title: None,
                                pinned,
                            });
                        }
                        TabDecl::Layout { title, node } => {
                            let child_id = self.insert_node_decl(*node, seen_items)?;
                            entries.push(TabEntry {
                                key: TabKey::Layout(child_id),
                                layout_title: Some(title),
                                pinned,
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
}
