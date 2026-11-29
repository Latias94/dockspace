use super::{
    AppliedCommand, Arc, CommandError, CommandOutcome, ItemDelta, ItemId, ItemPlace, ItemSource,
    Node, NodeId, ReferenceRole, RootId, TabKey, TabSource, Workspace, validate_item_source,
    validate_tab_source,
};

pub(in crate::graph::operation) fn select(
    workspace: &mut Workspace,
    source: &TabSource,
) -> Result<AppliedCommand, CommandError> {
    validate_tab_source(workspace, source)?;
    let tabs = source.tabs();
    let tab = source.tab();
    let changed = workspace.set_visible_tab_selection(tabs, tab)?;
    if changed {
        workspace.complete_selection_change(source.root(), tabs)?;
    }
    Ok(AppliedCommand {
        outcome: CommandOutcome::Selected { tab, tabs, changed },
        delta: ItemDelta::None,
    })
}

pub(in crate::graph::operation) fn select_item(
    workspace: &mut Workspace,
    source: &ItemSource,
) -> Result<AppliedCommand, CommandError> {
    validate_item_source(workspace, source)?;
    if workspace.item_is_hidden(source.item()) {
        return Err(CommandError::ItemHidden {
            item: source.item(),
        });
    }
    if let Some(tabs) = source.tabs()
        && workspace
            .root_structure(source.root())
            .is_some_and(|structure| !structure.has_composition())
    {
        let changed = workspace.set_visible_tab_selection(tabs, TabKey::for_item(source.item()))?;
        if changed {
            workspace.complete_selection_change(source.root(), tabs)?;
        }
        return Ok(AppliedCommand {
            outcome: CommandOutcome::ItemActivated {
                item: source.item(),
                changed,
            },
            delta: ItemDelta::None,
        });
    }
    let changed = activate_item_ancestry(workspace, source.root(), source.place(), source.item())?;
    if changed {
        workspace.complete_root_change(source.root())?;
    }
    Ok(AppliedCommand {
        outcome: CommandOutcome::ItemActivated {
            item: source.item(),
            changed,
        },
        delta: ItemDelta::None,
    })
}

/// Writes only the selections on a validated real item's current placement path.
/// Callers own source validation and complete the resulting root issuance once.
pub(super) fn activate_item_ancestry(
    workspace: &mut Workspace,
    root: RootId,
    place: ItemPlace,
    item: ItemId,
) -> Result<bool, CommandError> {
    let mut choices = Vec::new();
    if let Some(tabs) = place.tabs() {
        choices.push((tabs, TabKey::for_item(item)));
    }
    let mut node = place.owner_node();
    while let Some(parent) = workspace.parent_link(root, node) {
        if matches!(workspace.node(parent.parent), Some(Node::Tabs { .. })) {
            choices.push((parent.parent, TabKey::for_layout(node)));
        }
        node = parent.parent;
    }
    let mut changed = false;
    for (tabs, tab) in choices {
        changed |= workspace.set_visible_tab_selection(tabs, tab)?;
    }
    Ok(changed)
}

pub(super) fn set_item_visibility(
    workspace: &mut Workspace,
    source: &ItemSource,
    visible: bool,
) -> Result<AppliedCommand, CommandError> {
    validate_item_source(workspace, source)?;
    let item = source.item();
    let root = source.root();
    let changed = workspace.item_is_hidden(item) == visible;
    if changed {
        workspace.begin_root_edit(root);
        let hidden_items = Arc::make_mut(&mut workspace.storage.hidden_items);
        if visible {
            hidden_items.remove(&item);
        } else {
            hidden_items.insert(item);
        }
        let mut node = source.owner_node();
        loop {
            if matches!(workspace.node(node), Some(Node::Tabs { .. })) {
                workspace.repair_visible_tab_selection(node)?;
            }
            let Some(parent) = workspace.parent_link(root, node) else {
                break;
            };
            node = parent.parent;
        }
        workspace.complete_root_change(root)?;
        workspace.complete_root_structure(root)?;
    }
    Ok(AppliedCommand {
        outcome: CommandOutcome::ItemVisibilityChanged {
            item,
            root,
            visible,
            changed,
        },
        delta: ItemDelta::None,
    })
}

pub(super) fn reorder(
    workspace: &mut Workspace,
    source: &TabSource,
    insertion_index: usize,
) -> Result<AppliedCommand, CommandError> {
    validate_tab_source(workspace, source)?;
    let tabs = source.tabs();
    let tab = source.tab();
    let (from, to, changed) = reorder_tab(workspace, tabs, tab, insertion_index)?;
    if changed {
        workspace.complete_root_change(source.root())?;
    }
    Ok(AppliedCommand {
        outcome: CommandOutcome::Reordered {
            tab,
            tabs,
            from,
            to,
            changed,
        },
        delta: ItemDelta::None,
    })
}

pub(super) fn reorder_tab(
    workspace: &mut Workspace,
    tabs: NodeId,
    item: TabKey,
    insertion_index: usize,
) -> Result<(usize, usize, bool), CommandError> {
    let has_layout = workspace
        .node(tabs)
        .is_some_and(|node| node.child_nodes().next().is_some());
    if has_layout && let Some(root) = workspace.node_root(tabs) {
        workspace.begin_root_edit(root);
    }
    let node = workspace
        .storage
        .nodes
        .get_mut(tabs)
        .ok_or(CommandError::MissingNode {
            role: ReferenceRole::Source,
            node: tabs,
        })?;
    let Node::Tabs { items, .. } = node else {
        return Err(CommandError::NodeIsNotTabs { node: tabs });
    };
    if insertion_index > items.len() {
        return Err(CommandError::TabIndexOutOfBounds {
            tabs,
            index: insertion_index,
            len: items.len(),
        });
    }
    let from = items
        .iter()
        .position(|entry| *entry == item)
        .ok_or(CommandError::TabNotInTabs { tabs, tab: item })?;
    let to = if insertion_index > from {
        insertion_index - 1
    } else {
        insertion_index
    };
    if from == to {
        return Ok((from, to, false));
    }
    items.remove(from);
    items.insert(to, item);
    if has_layout {
        workspace.refresh_child_placements(tabs);
    }
    Ok((from, to, true))
}

pub(super) fn remove_tab(
    workspace: &mut Workspace,
    tabs: NodeId,
    tab: TabKey,
) -> Result<(), CommandError> {
    let node = workspace
        .storage
        .nodes
        .get_mut(tabs)
        .ok_or(CommandError::MissingNode {
            role: ReferenceRole::Source,
            node: tabs,
        })?;
    let Node::Tabs {
        items,
        selected,
        mru,
        ..
    } = node
    else {
        return Err(CommandError::NodeIsNotTabs { node: tabs });
    };
    let index = items
        .iter()
        .position(|entry| *entry == tab)
        .ok_or(CommandError::TabNotInTabs { tabs, tab })?;
    items.remove(index);
    mru.retain(|entry| *entry != tab);
    if *selected == Some(tab) {
        *selected = mru.first().copied();
    }
    workspace.repair_visible_tab_selection(tabs)?;
    workspace.refresh_child_placements(tabs);
    Ok(())
}
