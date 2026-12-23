//! Source membership and item-level permissions.

use super::{DockPolicy, DragSource, ItemId, TabKey, WorkspaceTree};
use std::ops::ControlFlow;

/// Collects every [`ItemId`] owned by `source`.
pub(crate) fn collect_source_items(tree: &WorkspaceTree, source: DragSource) -> Vec<ItemId> {
    let mut items = Vec::new();
    let _ = visit_source(tree, source, &mut |item| {
        items.push(item);
        ControlFlow::<()>::Continue(())
    });
    items
}

pub(crate) fn visit_source<B>(
    tree: &WorkspaceTree,
    source: DragSource,
    f: &mut impl FnMut(ItemId) -> ControlFlow<B>,
) -> ControlFlow<B> {
    let node = match source {
        DragSource::Pane(id) | DragSource::Tabs(id) => Some(id),
        DragSource::Tab { key, .. } => match key {
            TabKey::Item(item) => return f(item),
            TabKey::Layout(id) => Some(id),
        },
        DragSource::Root(id) => tree.roots.get(&id).map(|r| r.node),
        DragSource::Floating(id) => tree
            .surfaces
            .values()
            .flat_map(|s| &s.contained)
            .find(|fl| fl.id == id)
            .and_then(|fl| tree.roots.get(&fl.root))
            .map(|r| r.node),
    };
    node.map_or(ControlFlow::Continue(()), |n| tree.visit_node_items(n, f))
}

fn source_all(tree: &WorkspaceTree, source: DragSource, allow: impl Fn(ItemId) -> bool) -> bool {
    let mut any = false;
    visit_source(tree, source, &mut |item| {
        any = true;
        if allow(item) {
            ControlFlow::Continue(())
        } else {
            ControlFlow::Break(())
        }
    })
    .is_continue()
        && any
}

/// Returns whether policy permits floating or popping out every item inside `source`.
pub(crate) fn can_float_source(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: DragSource,
) -> bool {
    source_all(tree, source, |item| policy.can_float_item(item))
}

/// Returns whether policy permits dragging every item inside `source`.
pub(crate) fn can_drag_source(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: DragSource,
) -> bool {
    policy.allow_docking && can_move_source(tree, policy, source)
}

pub(crate) fn can_move_source(
    tree: &WorkspaceTree,
    policy: &DockPolicy,
    source: DragSource,
) -> bool {
    source_all(tree, source, |item| policy.can_move_item(item))
}
