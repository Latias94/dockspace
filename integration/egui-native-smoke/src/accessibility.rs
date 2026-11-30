//! Reconstructs a viewport's semantic tree from incremental egui output.

use std::collections::{BTreeMap, BTreeSet};

use egui::accesskit::{self, Node, NodeId, TreeInfo, TreeUpdate};

/// A viewport's reachable accessibility nodes after its latest delta.
#[derive(Default)]
pub struct AccessibilityTree {
    tree: Option<TreeInfo>,
    nodes: BTreeMap<NodeId, Node>,
}

impl AccessibilityTree {
    /// Applies an output delta and prunes children detached from the tree.
    ///
    /// # Errors
    ///
    /// Returns an error for an incomplete or cyclic accessibility tree.
    pub fn apply(&mut self, update: &TreeUpdate) -> Result<(), String> {
        if let Some(tree) = &update.tree {
            self.tree = Some(tree.clone());
        }
        self.nodes.extend(update.nodes.iter().cloned());
        let root = self
            .tree
            .as_ref()
            .ok_or("the initial accessibility update omitted its root")?
            .root;
        let mut reachable = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            if !reachable.insert(id) {
                return Err(format!("accessibility tree repeats child {id:?}"));
            }
            let node = self
                .nodes
                .get(&id)
                .ok_or_else(|| format!("accessibility tree lacks node {id:?}"))?;
            pending.extend_from_slice(node.children());
        }
        self.nodes.retain(|id, _| reachable.contains(id));
        Ok(())
    }

    /// Returns the reachable nodes of the current tree.
    pub fn nodes(&self) -> impl Iterator<Item = (&NodeId, &Node)> {
        self.nodes.iter()
    }

    /// Returns a node's bounds after applying its ancestor transforms.
    pub fn bounds(&self, id: NodeId) -> Option<accesskit::Rect> {
        let node = self.nodes.get(&id)?;
        let bounds = node.bounds()?;
        let mut transform = node.transform().copied().unwrap_or_default();
        let root = self.tree.as_ref()?.root;
        let mut current = id;
        while current != root {
            let (&parent_id, parent) = self
                .nodes
                .iter()
                .find(|(_, parent)| parent.children().contains(&current))?;
            transform = parent.transform().copied().unwrap_or_default() * transform;
            current = parent_id;
        }
        Some(transform.transform_rect_bbox(bounds))
    }

    /// Expands the latest delta and resolves all bounds to viewport points.
    pub fn snapshot_in_points(&self, update: &TreeUpdate, pixels_per_point: f32) -> TreeUpdate {
        let mut snapshot = update.clone();
        snapshot.tree.clone_from(&self.tree);
        let scale = accesskit::Affine::scale(1.0 / f64::from(pixels_per_point));
        snapshot.nodes = self
            .nodes
            .iter()
            .map(|(&id, node)| {
                let mut node = node.clone();
                if let Some(bounds) = self.bounds(id) {
                    node.set_bounds(scale.transform_rect_bbox(bounds));
                }
                node.clear_transform();
                (id, node)
            })
            .collect();
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use egui::accesskit::{Affine, Rect, Role, TreeId, Vec2};

    use super::*;

    #[test]
    fn delta_preserves_placement_transform_until_the_pane_is_detached() {
        let root = NodeId(1);
        let placement = NodeId(2);
        let pane = NodeId(3);
        let mut root_node = Node::new(Role::Window);
        root_node.set_children(vec![placement]);
        root_node.set_transform(Affine::scale(2.0));
        let mut placement_node = Node::new(Role::Group);
        placement_node.set_children(vec![pane]);
        placement_node.set_transform(Affine::translate(Vec2::new(20.0, 30.0)) * Affine::scale(1.5));
        let mut pane_node = Node::new(Role::Pane);
        pane_node.set_bounds(Rect::new(2.0, 4.0, 12.0, 14.0));
        let mut tree = AccessibilityTree::default();
        tree.apply(&TreeUpdate {
            nodes: vec![
                (root, root_node),
                (placement, placement_node.clone()),
                (pane, pane_node.clone()),
            ],
            tree: Some(TreeInfo::new(root)),
            tree_id: TreeId::ROOT,
            focus: root,
        })
        .unwrap();

        pane_node.set_label("Updated pane");
        let mut delta = TreeUpdate {
            nodes: vec![(pane, pane_node)],
            tree: None,
            tree_id: TreeId::ROOT,
            focus: root,
        };
        tree.apply(&delta).unwrap();
        assert_eq!(tree.bounds(pane), Some(Rect::new(46.0, 72.0, 76.0, 102.0)));
        let snapshot = tree.snapshot_in_points(&delta, 2.0);
        let (_, pane_node) = snapshot.nodes.iter().find(|(id, _)| *id == pane).unwrap();
        assert_eq!(pane_node.bounds(), Some(Rect::new(23.0, 36.0, 38.0, 51.0)));
        assert_eq!(pane_node.label(), Some("Updated pane"));

        placement_node.set_children(Vec::new());
        delta.nodes = vec![(placement, placement_node)];
        tree.apply(&delta).unwrap();
        assert!(tree.bounds(pane).is_none());
    }
}
