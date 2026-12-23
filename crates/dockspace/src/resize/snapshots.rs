//! Rollback and change detection for the touched subset of weights.

use super::{BTreeMap, NodeId, NodeKind, WorkspaceTree};

#[derive(Clone, Debug)]
pub(crate) enum SavedNodeWeights {
    Split {
        children: Vec<NodeId>,
        weights: Vec<f64>,
    },
    Grid {
        children: Vec<NodeId>,
        rows: Vec<f64>,
        cols: Vec<f64>,
    },
}

/// Records `node_id`'s pre-gesture weights into `snapshot` if not already captured.
pub(crate) fn record_node_weights_if_absent(
    snapshot: &mut BTreeMap<NodeId, SavedNodeWeights>,
    tree: &WorkspaceTree,
    node_id: NodeId,
) {
    if snapshot.contains_key(&node_id) {
        return;
    }
    let Some(node) = tree.nodes.get(&node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Split { children, .. } => {
            snapshot.insert(
                node_id,
                SavedNodeWeights::Split {
                    children: children.iter().map(|c| c.node).collect(),
                    weights: children.iter().map(|c| c.weight).collect(),
                },
            );
        }
        NodeKind::Grid {
            row_weights,
            col_weights,
            children,
            ..
        } => {
            snapshot.insert(
                node_id,
                SavedNodeWeights::Grid {
                    children: children.clone(),
                    rows: row_weights.clone(),
                    cols: col_weights.clone(),
                },
            );
        }
        _ => {}
    }
}

/// Only nodes touched by the gesture participate in the comparison.
pub(crate) fn weights_changed_from_snapshot(
    tree: &WorkspaceTree,
    snapshot: &BTreeMap<NodeId, SavedNodeWeights>,
) -> bool {
    snapshot.iter().any(
        |(id, saved)| match (tree.nodes.get(id).map(|node| &node.kind), saved) {
            (Some(NodeKind::Split { children, .. }), SavedNodeWeights::Split { weights, .. }) => {
                children
                    .iter()
                    .map(|child| child.weight)
                    .ne(weights.iter().copied())
            }
            (
                Some(NodeKind::Grid {
                    row_weights,
                    col_weights,
                    ..
                }),
                SavedNodeWeights::Grid { rows, cols, .. },
            ) => row_weights != rows || col_weights != cols,
            _ => true,
        },
    )
}

/// Restores saved weights snapshot ONLY for matching nodes whose child signatures still match.
pub(crate) fn restore_weights_snapshot(
    tree: &mut WorkspaceTree,
    snapshot: &BTreeMap<NodeId, SavedNodeWeights>,
) {
    for (id, saved) in snapshot {
        let Some(node) = tree.nodes.get_mut(id) else {
            continue;
        };
        match (&mut node.kind, saved) {
            (
                NodeKind::Split { children, .. },
                SavedNodeWeights::Split {
                    children: saved_ids,
                    weights,
                },
            ) if children.len() == weights.len()
                && children.len() == saved_ids.len()
                && children
                    .iter()
                    .zip(saved_ids)
                    .all(|(c, sid)| c.node == *sid) =>
            {
                for (c, &w) in children.iter_mut().zip(weights) {
                    c.weight = w;
                }
            }
            (
                NodeKind::Grid {
                    row_weights,
                    col_weights,
                    children,
                    ..
                },
                SavedNodeWeights::Grid {
                    children: saved_ids,
                    rows,
                    cols,
                },
            ) if children == saved_ids => {
                row_weights.clone_from(rows);
                col_weights.clone_from(cols);
            }
            _ => {}
        }
    }
}
