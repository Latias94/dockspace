use super::tabs::{activate_item_ancestry, remove_tab, reorder_tab};
use super::{
    AppliedCommand, Arc, Axis, CommandError, CommandOutcome, DockPolicySnapshot, DockTarget,
    EdgeTarget, ItemDelta, ItemId, ItemPlace, ItemSource, MoveEffects, MovePayload, Node, NodeId,
    NodeSource, ReferenceRole, RootContent, RootId, SplitWeight, TabKey, Workspace, check_move,
    cleanup_empty_source_root, detach_root, edge_axis_and_order, payload_node, payload_root,
    tabs_len, target_is_tabs, target_node, target_root, validate_target,
};

#[derive(Debug)]
enum DetachedPayload {
    Item {
        source_root: RootId,
        item: ItemId,
        standalone: bool,
    },
    Node {
        source_root: RootId,
        node: NodeId,
        items: Vec<ItemId>,
        selected: Option<TabKey>,
        mru: Option<Vec<TabKey>>,
        merge_tabs: bool,
        central: Option<NodeId>,
    },
}

impl DetachedPayload {
    fn source_root(&self) -> RootId {
        match self {
            Self::Item { source_root, .. } | Self::Node { source_root, .. } => *source_root,
        }
    }

    fn items(&self) -> Vec<ItemId> {
        match self {
            Self::Item { item, .. } => vec![*item],
            Self::Node { items, .. } => items.clone(),
        }
    }
}

pub(super) fn open(
    workspace: &mut Workspace,
    item: ItemId,
    target: &DockTarget,
) -> Result<AppliedCommand, CommandError> {
    validate_target(workspace, target)?;
    let root = target_root(target);
    let payload = DetachedPayload::Item {
        source_root: root,
        item,
        standalone: false,
    };
    let _ = insert_payload(workspace, payload, target)?;
    let location = workspace
        .locate_item_by_id(item)
        .ok_or(CommandError::Invariant {
            stage: "locate newly opened item for ancestor activation",
        })?;
    activate_item_ancestry(workspace, root, location.place, item)?;
    workspace.complete_root_change(root)?;
    workspace.complete_root_structure(root)?;
    Ok(AppliedCommand {
        outcome: CommandOutcome::Opened { item, root },
        delta: ItemDelta::Open(item),
    })
}

pub(super) fn move_payload(
    workspace: &mut Workspace,
    policy: Option<&DockPolicySnapshot>,
    payload: &MovePayload,
    target: &DockTarget,
) -> Result<(AppliedCommand, MoveEffects), CommandError> {
    // This private owner checks and executes the exact command against its
    // exclusive candidate. No checked token or index can cross a mutation.
    check_move(workspace, policy, payload, target)?;

    let in_place = if let Some((tabs, tab)) =
        super::authorization::same_tabs_move_source(workspace, payload, target)
    {
        match target {
            DockTarget::Center(_) => Some(false),
            DockTarget::TabGap { index, .. } => Some(reorder_tab(workspace, tabs, tab, *index)?.2),
            DockTarget::InnerEdge(_) | DockTarget::OuterEdge(_) => None,
        }
    } else if let MovePayload::Item(source) = payload {
        item_move_is_noop(workspace, source, target).then_some(false)
    } else {
        None
    };
    if let Some(changed) = in_place {
        let source_root = payload_root(payload);
        if changed {
            workspace.complete_root_change(source_root)?;
        }
        let items = match payload {
            MovePayload::Item(source) => vec![source.item()],
            MovePayload::Tabs(source) | MovePayload::Subtree(source) => {
                workspace.collect_items_in_subtree(source.node())
            }
        };
        return Ok((
            AppliedCommand {
                outcome: CommandOutcome::Moved {
                    items,
                    source_root,
                    target_root: target_root(target),
                    changed,
                },
                delta: ItemDelta::None,
            },
            MoveEffects::default(),
        ));
    }

    if let Some(source_node) = payload_node(payload)
        && source_node == target_node(target)
        && target_is_tabs(target)
    {
        return Ok((
            AppliedCommand {
                outcome: CommandOutcome::Moved {
                    items: workspace.collect_items_in_subtree(source_node),
                    source_root: payload_root(payload),
                    target_root: target_root(target),
                    changed: false,
                },
                delta: ItemDelta::None,
            },
            MoveEffects::default(),
        ));
    }

    let exact_noop_source = match (payload, target) {
        (
            MovePayload::Tabs(source) | MovePayload::Subtree(source),
            DockTarget::InnerEdge(target),
        ) if node_move_is_exact_inner_edge_noop(workspace, source, target) => Some(source),
        _ => None,
    };
    if let Some(source) = exact_noop_source {
        return Ok((
            AppliedCommand {
                outcome: CommandOutcome::Moved {
                    items: workspace.collect_items_in_subtree(source.node()),
                    source_root: source.root(),
                    target_root: target_root(target),
                    changed: false,
                },
                delta: ItemDelta::None,
            },
            MoveEffects::default(),
        ));
    }

    // Source removal may prune a layout child from an ancestor destination.
    // Only this candidate's insertion gap changes; captured authority was checked above.
    let reveal_item = workspace
        .root_structure(target_root(target))
        .filter(|structure| structure.has_composition())
        .and_then(|_| match payload {
            MovePayload::Item(source) => {
                (!workspace.item_is_hidden(source.item())).then_some(source.item())
            }
            MovePayload::Tabs(source) | MovePayload::Subtree(source) => {
                workspace.first_active_item(source.node())
            }
        });
    let mut insertion_target = target.clone();
    let detached = detach_payload(workspace, payload, Some(&mut insertion_target))?;
    let source_root = detached.source_root();
    let items = detached.items();
    let target_root = target_root(target);
    let inserted_split = insert_payload(workspace, detached, &insertion_target)?;
    if let Some(item) = reveal_item {
        let location = workspace
            .locate_item_by_id(item)
            .ok_or(CommandError::Invariant {
                stage: "locate moved content for destination activation",
            })?;
        activate_item_ancestry(workspace, target_root, location.place, item)?;
    }
    let retired_source_surface = cleanup_empty_source_root(workspace, source_root)?;
    workspace.complete_root_change(source_root)?;
    if target_root != source_root {
        workspace.complete_root_change(target_root)?;
    }
    Ok((
        AppliedCommand {
            outcome: CommandOutcome::Moved {
                items,
                source_root,
                target_root,
                changed: true,
            },
            delta: ItemDelta::None,
        },
        MoveEffects {
            inserted_split,
            retired_source_surface,
        },
    ))
}

fn node_move_is_exact_inner_edge_noop(
    workspace: &Workspace,
    source: &NodeSource,
    target: &EdgeTarget,
) -> bool {
    if source.root() != target.root() {
        return false;
    }
    let Some(root) = workspace.storage.roots.get(&source.root()) else {
        return false;
    };
    if root
        .central
        .is_some_and(|central| workspace.subtree_contains(source.node(), central))
    {
        return false;
    }
    let Some(source_parent) = workspace.parent_link(source.root(), source.node()) else {
        return false;
    };
    let Some(target_parent) = workspace.parent_link(target.root(), target.node()) else {
        return false;
    };
    if source_parent.parent != target_parent.parent {
        return false;
    }
    let Some(Node::Split {
        axis,
        children,
        weights,
        ..
    }) = workspace.storage.nodes.get(source_parent.parent)
    else {
        return false;
    };
    if children.len() != weights.len() {
        return false;
    }
    let (target_axis, insert_before) = edge_axis_and_order(target.edge());
    if *axis != target_axis {
        return false;
    }

    let mut simulated_children = children.clone();
    let mut simulated_weights = weights.clone();
    if remove_split_child_from_roster(
        &mut simulated_children,
        &mut simulated_weights,
        source_parent.index,
    )
    .is_err()
    {
        return false;
    }
    if split_existing_branch_roster(
        &mut simulated_children,
        &mut simulated_weights,
        target.node(),
        source.node(),
        insert_before,
        target.fraction().get(),
        target_axis,
    )
    .is_err()
    {
        return false;
    }

    simulated_children == *children && simulated_weights == *weights
}

fn item_move_is_noop(workspace: &Workspace, source: &ItemSource, target: &DockTarget) -> bool {
    if source.tabs().is_none() && source.owner_node() == target_node(target) {
        return true;
    }
    match target {
        DockTarget::InnerEdge(target) | DockTarget::OuterEdge(target)
            if Some(target.node()) == source.tabs() =>
        {
            matches!(
                workspace.storage.nodes.get(source.owner_node()),
                Some(Node::Tabs { items, .. }) if items.len() == 1
            ) && workspace
                .storage
                .roots
                .get(&source.root())
                .is_some_and(|record| record.central != source.tabs())
        }
        DockTarget::Center(_)
        | DockTarget::TabGap { .. }
        | DockTarget::InnerEdge(_)
        | DockTarget::OuterEdge(_) => false,
    }
}

pub(super) fn detach_root_content(
    workspace: &mut Workspace,
    content: &RootContent,
) -> Result<(NodeId, Option<NodeId>, Vec<ItemId>, ItemDelta), CommandError> {
    match content {
        RootContent::OpenItem(item) => {
            let node = workspace.insert_runtime_node(Node::tabs([*item]));
            Ok((node, None, vec![*item], ItemDelta::Open(*item)))
        }
        RootContent::Move(payload) => {
            let detached = detach_payload(workspace, payload, None)?;
            let items = detached.items();
            cleanup_empty_source_root(workspace, detached.source_root())?;
            // RootContent::Move always removes actual content from its donor.
            // This completion precedes the next command's capture/check.
            workspace.complete_root_change(detached.source_root())?;
            workspace.complete_root_structure(detached.source_root())?;
            match detached {
                DetachedPayload::Item {
                    item, standalone, ..
                } => {
                    let value = if standalone {
                        Node::pane(item)
                    } else {
                        Node::tabs([item])
                    };
                    let node = workspace.insert_runtime_node(value);
                    Ok((node, None, items, ItemDelta::None))
                }
                DetachedPayload::Node { node, central, .. } => {
                    Ok((node, central, items, ItemDelta::None))
                }
            }
        }
    }
}

fn detach_payload(
    workspace: &mut Workspace,
    payload: &MovePayload,
    destination: Option<&mut DockTarget>,
) -> Result<DetachedPayload, CommandError> {
    match payload {
        MovePayload::Item(source) => {
            remove_item(workspace, source.owner_node(), source.item(), destination)?;
            Ok(DetachedPayload::Item {
                source_root: source.root(),
                item: source.item(),
                standalone: matches!(source.place(), ItemPlace::Pane { .. }),
            })
        }
        MovePayload::Tabs(source) | MovePayload::Subtree(source) => {
            let mut node = source.node();
            let source_root = source.root();
            let items = workspace.collect_items_in_subtree(node);
            let (selected, mru, is_tabs) = match workspace.storage.nodes.get(node) {
                Some(Node::Tabs { selected, mru, .. }) => (*selected, Some(mru.clone()), true),
                Some(Node::Pane { .. } | Node::Split { .. } | Node::Grid { .. }) => {
                    (None, None, false)
                }
                None => {
                    return Err(CommandError::MissingNode {
                        role: ReferenceRole::Source,
                        node,
                    });
                }
            };
            let central = if moves_central_tab_contents(workspace, payload) {
                // A central container belongs to its root. Moving its tabs
                // transfers their state while leaving that container empty.
                workspace.begin_root_edit(source_root);
                let source =
                    workspace
                        .storage
                        .nodes
                        .get_mut(node)
                        .ok_or(CommandError::MissingNode {
                            role: ReferenceRole::Source,
                            node,
                        })?;
                let title = match source {
                    Node::Tabs { layout_title, .. } => layout_title.clone(),
                    _ => None,
                };
                let mut empty = Node::tabs([]);
                empty.set_layout_title(title);
                let mut contents = std::mem::replace(source, empty);
                contents.set_layout_title(None);
                node = workspace.insert_runtime_node(contents);
                None
            } else {
                detach_node(workspace, source_root, node, destination)?
            };
            Ok(DetachedPayload::Node {
                source_root,
                node,
                items,
                selected,
                mru,
                merge_tabs: is_tabs && matches!(payload, MovePayload::Tabs(_)),
                central,
            })
        }
    }
}

pub(in crate::graph::operation) fn moves_central_tab_contents(
    workspace: &Workspace,
    payload: &MovePayload,
) -> bool {
    matches!(payload, MovePayload::Tabs(source) if workspace.root(source.root()).is_some_and(
        |record| record.central == Some(source.node()) && record.node != source.node()
    ))
}

pub(in crate::graph::operation) fn detach_node(
    workspace: &mut Workspace,
    root: RootId,
    node: NodeId,
    destination: Option<&mut DockTarget>,
) -> Result<Option<NodeId>, CommandError> {
    let record = *workspace
        .storage
        .roots
        .get(&root)
        .ok_or(CommandError::MissingRoot { root })?;
    if record.node == node {
        detach_root(workspace, root)?;
        return Ok(record.central);
    }
    if let Some(central) = record.central
        && workspace.subtree_contains(node, central)
    {
        return Err(CommandError::CentralNodeWouldDetach {
            root,
            source_node: node,
            central,
        });
    }
    let parent = workspace
        .parent_link(root, node)
        .ok_or(CommandError::NodeOutsideRoot {
            role: ReferenceRole::Source,
            root,
            node,
        })?;
    remove_child(workspace, parent.parent, parent.index, destination)?;
    Ok(None)
}

pub(in crate::graph::operation) fn remove_item(
    workspace: &mut Workspace,
    owner: NodeId,
    item: ItemId,
    destination: Option<&mut DockTarget>,
) -> Result<(), CommandError> {
    if let Some(Node::Pane { item: actual }) = workspace.node(owner) {
        if *actual != item {
            return Err(CommandError::ItemNotInTabs { tabs: owner, item });
        }
        let root = workspace.node_root(owner).ok_or(CommandError::Invariant {
            stage: "locate removed pane root",
        })?;
        detach_node(workspace, root, owner, destination)?;
        workspace.remove_runtime_node(owner);
        return Ok(());
    }
    remove_tab(workspace, owner, TabKey::for_item(item))
}

fn remove_child(
    workspace: &mut Workspace,
    mut parent: NodeId,
    mut index: usize,
    mut destination: Option<&mut DockTarget>,
) -> Result<(), CommandError> {
    let root = workspace.node_root(parent).ok_or(CommandError::Invariant {
        stage: "locate structural child removal root",
    })?;
    let removed = workspace
        .node(parent)
        .and_then(|value| value.child_nodes().find(|(slot, _)| *slot == index))
        .map(|(_, child)| child)
        .ok_or(CommandError::Invariant {
            stage: "detach indexed structural child",
        })?;
    workspace.begin_root_edit(root);
    workspace.unroot_subtree(removed);
    loop {
        let ancestor = workspace.parent_link(root, parent);
        let central = workspace.root(root).and_then(|record| record.central);
        let current = workspace.node(parent).ok_or(CommandError::MissingNode {
            role: ReferenceRole::Source,
            node: parent,
        })?;
        let empty = match current {
            Node::Tabs { .. } => {
                let retain_empty = destination.as_deref().is_some_and(|target| {
                    matches!(target, DockTarget::Center(target) | DockTarget::TabGap { target, .. }
                        if target.tabs() == parent)
                });
                let child = current
                    .child_nodes()
                    .find(|(slot, _)| *slot == index)
                    .map(|(_, child)| child)
                    .ok_or(CommandError::Invariant {
                        stage: "remove actual layout-tab roster entry",
                    })?;
                remove_tab(workspace, parent, TabKey::for_layout(child))?;
                if let Some(DockTarget::TabGap { target, index: gap }) = destination.as_deref_mut()
                    && target.tabs() == parent
                    && index < *gap
                {
                    *gap -= 1;
                }
                matches!(workspace.node(parent), Some(Node::Tabs { items, .. }) if items.is_empty())
                    && central != Some(parent)
                    && !retain_empty
            }
            Node::Split { .. } => {
                let Some(Node::Split {
                    children, weights, ..
                }) = workspace.storage.nodes.get_mut(parent)
                else {
                    unreachable!()
                };
                remove_split_child_from_roster(children, weights, index)?;
                children.is_empty()
            }
            Node::Grid { .. } => {
                let value =
                    workspace
                        .storage
                        .nodes
                        .get_mut(parent)
                        .ok_or(CommandError::MissingNode {
                            role: ReferenceRole::Source,
                            node: parent,
                        })?;
                let Node::Grid { children, .. } = value else {
                    unreachable!()
                };
                if index >= children.len() {
                    return Err(CommandError::Invariant {
                        stage: "remove actual grid roster entry",
                    });
                }
                children.remove(index);
                let empty = children.is_empty();
                if !empty {
                    value
                        .repair_grid_tracks()
                        .map_err(|source| CommandError::InvalidGrid {
                            node: parent,
                            source,
                        })?;
                }
                empty
            }
            Node::Pane { .. } => {
                return Err(CommandError::Invariant {
                    stage: "remove structural child from a bare pane",
                });
            }
        };
        if !empty {
            workspace.refresh_child_placements(parent);
            return Ok(());
        }
        if let Some(ancestor) = ancestor {
            workspace.remove_runtime_node(parent);
            parent = ancestor.parent;
            index = ancestor.index;
        } else {
            detach_root(workspace, root)?;
            workspace.remove_runtime_node(parent);
            return Ok(());
        }
    }
}

fn remove_split_child_from_roster(
    children: &mut Vec<NodeId>,
    weights: &mut Vec<SplitWeight>,
    index: usize,
) -> Result<(), CommandError> {
    if index >= children.len() || index >= weights.len() {
        return Err(CommandError::Invariant {
            stage: "detach indexed split child",
        });
    }
    children.remove(index);
    weights.remove(index);
    if weights.len() == 1 {
        weights[0] = SplitWeight::new(1.0).map_err(|_| CommandError::Invariant {
            stage: "assign singleton split weight",
        })?;
    } else if !weights.is_empty() {
        *weights =
            SplitWeight::normalize(weights.iter().map(|weight| weight.get())).map_err(|_| {
                CommandError::Invariant {
                    stage: "normalize weights after detaching child",
                }
            })?;
    }
    Ok(())
}

fn insert_payload(
    workspace: &mut Workspace,
    payload: DetachedPayload,
    target: &DockTarget,
) -> Result<Option<NodeId>, CommandError> {
    match target {
        DockTarget::Center(target) => {
            let index = tabs_len(workspace, target.tabs())?;
            merge_payload_into_tabs(workspace, payload, target.tabs(), index).map(|()| None)
        }
        DockTarget::TabGap { target, index } => {
            merge_payload_into_tabs(workspace, payload, target.tabs(), *index).map(|()| None)
        }
        DockTarget::InnerEdge(target) | DockTarget::OuterEdge(target) => {
            insert_payload_at_edge(workspace, &payload, target).map(Some)
        }
    }
}

fn merge_payload_into_tabs(
    workspace: &mut Workspace,
    payload: DetachedPayload,
    target: NodeId,
    index: usize,
) -> Result<(), CommandError> {
    if matches!(payload, DetachedPayload::Node { .. })
        && let Some(root) = workspace.node_root(target)
    {
        workspace.begin_root_edit(root);
    }
    if let Some(Node::Pane { item }) = workspace.node(target) {
        let item = *item;
        if let Some(root) = workspace.node_root(target) {
            workspace.begin_root_edit(root);
        }
        workspace.storage.nodes.replace(target, Node::tabs([item]));
    }
    let (items, selected, mru) = match payload {
        DetachedPayload::Item { item, .. } => (
            vec![TabKey::for_item(item)],
            Some(TabKey::for_item(item)),
            None,
        ),
        DetachedPayload::Node {
            node,
            merge_tabs: true,
            selected,
            mru,
            ..
        } => {
            let source =
                workspace
                    .storage
                    .nodes
                    .get_mut(node)
                    .ok_or(CommandError::MissingNode {
                        role: ReferenceRole::Source,
                        node,
                    })?;
            let Node::Tabs {
                items,
                selected: source_selected,
                mru: source_mru,
                ..
            } = source
            else {
                return Err(CommandError::NodeIsNotTabs { node });
            };
            let items = std::mem::take(items);
            *source_selected = None;
            source_mru.clear();
            workspace.remove_runtime_node(node);
            (items, selected, mru)
        }
        DetachedPayload::Node { node, .. } => {
            let tab = match workspace.node(node) {
                Some(Node::Pane { item }) => {
                    let tab = TabKey::for_item(*item);
                    workspace.remove_runtime_node(node);
                    tab
                }
                Some(_) => TabKey::for_layout(node),
                None => {
                    return Err(CommandError::MissingNode {
                        role: ReferenceRole::Source,
                        node,
                    });
                }
            };
            (vec![tab], Some(tab), None)
        }
    };
    insert_tabs(workspace, target, index, &items, selected, mru.as_deref())
}

fn insert_tabs(
    workspace: &mut Workspace,
    tabs: NodeId,
    index: usize,
    inserted: &[TabKey],
    selected_item: Option<TabKey>,
    source_mru: Option<&[TabKey]>,
) -> Result<(), CommandError> {
    // A hidden payload retains its flag and does not displace visible focus in
    // its destination. An entirely hidden destination keeps a legal selection.
    let selected_item = selected_item
        .filter(|tab| workspace.tab_is_visible(*tab))
        .or_else(|| workspace.visible_tab_selection(tabs))
        .or_else(|| {
            inserted
                .iter()
                .copied()
                .find(|tab| workspace.tab_is_visible(*tab))
        })
        .or(selected_item);
    let node = workspace
        .storage
        .nodes
        .get_mut(tabs)
        .ok_or(CommandError::MissingNode {
            role: ReferenceRole::Target,
            node: tabs,
        })?;
    let Node::Tabs {
        items,
        selected,
        mru: target_mru,
        ..
    } = node
    else {
        return Err(CommandError::NodeIsNotTabs { node: tabs });
    };
    if index > items.len() {
        return Err(CommandError::TabIndexOutOfBounds {
            tabs,
            index,
            len: items.len(),
        });
    }
    let target_was_empty = items.is_empty();
    items.splice(index..index, inserted.iter().copied());
    if let Some(item) = selected_item {
        *selected = Some(item);
    }
    if target_was_empty && let Some(source_mru) = source_mru {
        *target_mru = source_mru.to_vec();
        if let Some(item) = selected_item {
            target_mru.retain(|entry| *entry != item);
            target_mru.insert(0, item);
        }
    } else {
        if let Some(item) = selected_item {
            target_mru.retain(|candidate| *candidate != item);
            target_mru.insert(0, item);
        }
        for &item in inserted {
            if Some(item) != selected_item {
                target_mru.push(item);
            }
        }
    }
    workspace.repair_visible_tab_selection(tabs)?;
    workspace.refresh_child_placements(tabs);
    if let Some(root) = workspace.node_root(tabs) {
        for tab in inserted {
            if let Some(child) = tab.layout() {
                workspace.assign_subtree(root, child, workspace.parent_link(root, child));
            }
        }
    }
    Ok(())
}

fn insert_payload_at_edge(
    workspace: &mut Workspace,
    payload: &DetachedPayload,
    target: &EdgeTarget,
) -> Result<NodeId, CommandError> {
    workspace.begin_root_edit(target.root());
    let payload_node = match payload {
        DetachedPayload::Item {
            item, standalone, ..
        } => {
            let value = if *standalone {
                Node::pane(*item)
            } else {
                Node::tabs([*item])
            };
            let node = workspace.insert_runtime_node(value);
            workspace.place_node(target.root(), node, None);
            node
        }
        DetachedPayload::Node { node, .. } => {
            workspace.assign_subtree(target.root(), *node, None);
            *node
        }
    };
    let (axis, before) = edge_axis_and_order(target.edge());
    if let Some(parent) = workspace.parent_link(target.root(), target.node())
        && matches!(workspace.node(parent.parent), Some(Node::Split { axis: parent_axis, .. }) if *parent_axis == axis)
    {
        split_existing_branch(
            workspace,
            parent.parent,
            target.node(),
            payload_node,
            before,
            target.fraction().get(),
            axis,
        )?;
        return Ok(parent.parent);
    }
    wrap_target_branch(
        workspace,
        target.root(),
        target.node(),
        payload_node,
        axis,
        before,
        target.fraction().get(),
    )
}

#[allow(clippy::too_many_arguments)]
fn split_existing_branch(
    workspace: &mut Workspace,
    parent: NodeId,
    target: NodeId,
    payload: NodeId,
    before: bool,
    fraction: f64,
    axis: Axis,
) -> Result<(), CommandError> {
    let node = workspace
        .storage
        .nodes
        .get_mut(parent)
        .ok_or(CommandError::MissingNode {
            role: ReferenceRole::Target,
            node: parent,
        })?;
    let Node::Split {
        children, weights, ..
    } = node
    else {
        return Err(CommandError::NodeIsNotSplit { node: parent });
    };
    split_existing_branch_roster(children, weights, target, payload, before, fraction, axis)?;
    workspace.refresh_child_placements(parent);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn split_existing_branch_roster(
    children: &mut Vec<NodeId>,
    weights: &mut Vec<SplitWeight>,
    target: NodeId,
    payload: NodeId,
    before: bool,
    fraction: f64,
    axis: Axis,
) -> Result<(), CommandError> {
    let index =
        children
            .iter()
            .position(|child| *child == target)
            .ok_or(CommandError::Invariant {
                stage: "locate edge target in same-axis parent",
            })?;
    let branch = weights
        .get(index)
        .copied()
        .ok_or(CommandError::Invariant {
            stage: "locate edge target branch weight",
        })?
        .get();
    let payload_weight = SplitWeight::new(branch * fraction)
        .map_err(|_| CommandError::InvalidEdgeWeight { axis })?;
    let target_weight = SplitWeight::new(branch - payload_weight.get())
        .map_err(|_| CommandError::InvalidEdgeWeight { axis })?;
    weights[index] = target_weight;
    let insertion = if before { index } else { index + 1 };
    children.insert(insertion, payload);
    weights.insert(insertion, payload_weight);
    Ok(())
}

fn wrap_target_branch(
    workspace: &mut Workspace,
    root: RootId,
    target: NodeId,
    payload: NodeId,
    axis: Axis,
    before: bool,
    fraction: f64,
) -> Result<NodeId, CommandError> {
    let payload_weight =
        SplitWeight::new(fraction).map_err(|_| CommandError::InvalidEdgeWeight { axis })?;
    let target_weight =
        SplitWeight::new(1.0 - fraction).map_err(|_| CommandError::InvalidEdgeWeight { axis })?;
    let (children, weights) = if before {
        (vec![payload, target], vec![payload_weight, target_weight])
    } else {
        (vec![target, payload], vec![target_weight, payload_weight])
    };
    let previous_parent = workspace.parent_link(root, target);
    let wrapper = workspace.insert_runtime_node(Node::Split {
        axis,
        children,
        weights,
        layout_title: None,
    });
    if let Some(parent) = previous_parent {
        let node =
            workspace
                .storage
                .nodes
                .get_mut(parent.parent)
                .ok_or(CommandError::MissingNode {
                    role: ReferenceRole::Target,
                    node: parent.parent,
                })?;
        node.replace_child(parent.index, wrapper)
            .map_err(|_| CommandError::Invariant {
                stage: "replace wrapped target branch",
            })?;
    } else {
        let mut record = workspace
            .storage
            .roots
            .get(&root)
            .copied()
            .ok_or(CommandError::MissingRoot { root })?;
        if record.node != target {
            return Err(CommandError::NodeOutsideRoot {
                role: ReferenceRole::Target,
                root,
                node: target,
            });
        }
        record.node = wrapper;
        Arc::make_mut(&mut workspace.storage.roots).insert(root, record);
    }
    workspace.place_node(root, wrapper, previous_parent);
    workspace.refresh_child_placements(wrapper);
    Ok(wrapper)
}
