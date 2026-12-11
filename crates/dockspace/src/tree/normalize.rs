//! Canonicalization, sparse grid compaction, and unreachable arena cleanup.

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroUsize;

use super::{Node, NodeKind, NormalizeReport, SplitChild, TabEntry, WorkspaceTree};
use crate::error::DockError;
use crate::geometry::{Axis, scaled_sum, weight_share};
use crate::ids::{ItemId, NodeId, RootId, SurfaceId, TabKey};
use crate::model::{GridShape, SurfaceKind};

impl WorkspaceTree {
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

    pub(super) fn unlink_child(&mut self, target: NodeId) -> Result<(), DockError> {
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
}

pub(super) fn restore_selected_after_removal(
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
