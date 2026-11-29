use super::payload::detach_root_content;
use super::{
    AppliedCommand, Arc, CommandError, CommandOutcome, ContainedFloating, ContainedPosition,
    ContainedRosterSource, FloatingPresentationId, ItemDelta, Node, NodeSource, RootContent,
    RootId, RootPresentationOwner, RootPresentationTarget, RootRecord, SurfaceId,
    SurfacePresentation, Workspace, detach_root_presentation, retire_root, validate_node_source,
    validate_root_content, validate_root_source,
};

pub(super) fn attach_empty_surface(
    workspace: &mut Workspace,
    surface: SurfaceId,
    root: RootId,
) -> Result<AppliedCommand, CommandError> {
    ensure_root_ids_available(workspace, root)?;
    if workspace.storage.surfaces.contains_key(&surface) {
        return Err(CommandError::SurfaceIdCollision { surface });
    }
    let central = workspace.insert_runtime_node(Node::tabs([]));
    Arc::make_mut(&mut workspace.storage.roots)
        .insert(root, RootRecord::new(central).with_central(central));
    workspace
        .storage
        .surfaces
        .insert(surface, SurfacePresentation::with_main(root));
    workspace.complete_root_birth(root, RootPresentationOwner::Main { surface })?;
    Ok(AppliedCommand {
        outcome: CommandOutcome::EmptySurfaceAttached { surface, root },
        delta: ItemDelta::None,
    })
}

pub(super) fn retire_empty_surface(
    workspace: &mut Workspace,
    surface: SurfaceId,
) -> Result<AppliedCommand, CommandError> {
    let presentation = workspace
        .storage
        .surfaces
        .get(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    let mut roots = Vec::with_capacity(presentation.contained.len().saturating_add(1));
    roots.extend(presentation.main_root);
    for floating in &presentation.contained {
        let record = workspace.storage.contained_floatings.get(floating).ok_or(
            CommandError::MissingFloating {
                floating: *floating,
            },
        )?;
        roots.push(record.root);
    }
    let mut items = 0;
    for root in &roots {
        let record = workspace
            .storage
            .roots
            .get(root)
            .ok_or(CommandError::MissingRoot { root: *root })?;
        items += workspace.collect_items_in_subtree(record.node).len();
    }
    if items != 0 {
        return Err(CommandError::SurfaceNotEmpty { surface, items });
    }
    for root in roots {
        retire_root(workspace, root)?;
    }
    workspace.storage.surfaces.remove(&surface);
    Ok(AppliedCommand {
        outcome: CommandOutcome::EmptySurfaceRetired { surface },
        delta: ItemDelta::None,
    })
}

pub(super) fn create_surface_root(
    workspace: &mut Workspace,
    surface: SurfaceId,
    root: RootId,
    content: &RootContent,
) -> Result<AppliedCommand, CommandError> {
    ensure_root_ids_available(workspace, root)?;
    if workspace.storage.surfaces.contains_key(&surface) {
        return Err(CommandError::SurfaceIdCollision { surface });
    }
    validate_root_content(workspace, content)?;
    let (node, central, items, delta) = detach_root_content(workspace, content)?;
    Arc::make_mut(&mut workspace.storage.roots).insert(
        root,
        RootRecord {
            central,
            ..RootRecord::new(node)
        },
    );
    workspace
        .storage
        .surfaces
        .insert(surface, SurfacePresentation::with_main(root));
    workspace.complete_root_birth(root, RootPresentationOwner::Main { surface })?;
    Ok(AppliedCommand {
        outcome: CommandOutcome::SurfaceRootCreated {
            surface,
            root,
            items,
        },
        delta,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn create_contained_root(
    workspace: &mut Workspace,
    surface: SurfaceId,
    root: RootId,
    floating: FloatingPresentationId,
    rect: crate::geometry::LogicalRect,
    position: ContainedPosition,
    content: &RootContent,
) -> Result<AppliedCommand, CommandError> {
    ensure_root_ids_available(workspace, root)?;
    if workspace
        .storage
        .contained_floatings
        .contains_key(&floating)
    {
        return Err(CommandError::FloatingIdCollision { floating });
    }
    if !workspace.storage.surfaces.contains_key(&surface) {
        return Err(CommandError::MissingSurface { surface });
    }
    contained_insertion_index(workspace, surface, floating, position)?;
    validate_root_content(workspace, content)?;
    let (node, central, items, delta) = detach_root_content(workspace, content)?;
    if !workspace.storage.surfaces.contains_key(&surface) {
        return Err(CommandError::MissingSurface { surface });
    }
    let insertion_index = contained_insertion_index(workspace, surface, floating, position)?;
    Arc::make_mut(&mut workspace.storage.roots).insert(
        root,
        RootRecord {
            central,
            ..RootRecord::new(node)
        },
    );
    workspace
        .storage
        .contained_floatings
        .insert(floating, ContainedFloating::new(root, rect));
    let presentation = workspace
        .storage
        .surfaces
        .get_mut(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if insertion_index > presentation.contained.len() {
        return Err(CommandError::Invariant {
            stage: "insert contained at validated roster position",
        });
    }
    presentation.contained.insert(insertion_index, floating);
    workspace.complete_root_birth(root, RootPresentationOwner::Contained { surface, floating })?;
    Ok(AppliedCommand {
        outcome: CommandOutcome::ContainedRootCreated {
            surface,
            root,
            floating,
            items,
        },
        delta,
    })
}

pub(super) fn install_main_root(
    workspace: &mut Workspace,
    surface: SurfaceId,
    root: RootId,
    content: &RootContent,
) -> Result<AppliedCommand, CommandError> {
    ensure_root_ids_available(workspace, root)?;
    require_rootless_surface(workspace, surface)?;
    validate_root_content(workspace, content)?;
    let (node, central, items, delta) = detach_root_content(workspace, content)?;
    let presentation = workspace
        .storage
        .surfaces
        .get_mut(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if let Some(existing) = presentation.main_root {
        return Err(CommandError::SurfaceMainOccupied {
            surface,
            root: existing,
        });
    }
    Arc::make_mut(&mut workspace.storage.roots).insert(
        root,
        RootRecord {
            central,
            ..RootRecord::new(node)
        },
    );
    presentation.main_root = Some(root);
    workspace.complete_root_birth(root, RootPresentationOwner::Main { surface })?;
    Ok(AppliedCommand {
        outcome: CommandOutcome::MainRootInstalled {
            surface,
            root,
            items,
        },
        delta,
    })
}

pub(super) fn rehome_root(
    workspace: &mut Workspace,
    source: &NodeSource,
    target: RootPresentationTarget,
) -> Result<AppliedCommand, CommandError> {
    validate_node_source(workspace, source)?;
    let root = source.root();
    let root_node = workspace
        .storage
        .roots
        .get(&root)
        .ok_or(CommandError::MissingRoot { root })?
        .node;
    if source.node() != root_node {
        return Err(CommandError::NodeIsNotRoot {
            root,
            node: source.node(),
        });
    }

    let current = workspace
        .presentation_for_root(root)
        .ok_or(CommandError::Invariant {
            stage: "locate root presentation before rehome",
        })?;
    let outcome = match target {
        RootPresentationTarget::NewSurface { surface } => {
            rehome_root_to_new_surface(workspace, root, current, surface)
        }
        RootPresentationTarget::Main { surface } => {
            rehome_root_to_main(workspace, root, current, surface)
        }
        RootPresentationTarget::Contained {
            surface,
            floating,
            rect,
            position,
        } => rehome_root_to_contained(
            workspace,
            root,
            current,
            ContainedRehomeTarget {
                surface,
                floating,
                rect,
                position,
            },
        ),
    }?;
    let presentation = match target {
        RootPresentationTarget::NewSurface { surface }
        | RootPresentationTarget::Main { surface } => RootPresentationOwner::Main { surface },
        RootPresentationTarget::Contained {
            surface, floating, ..
        } => RootPresentationOwner::Contained { surface, floating },
    };
    workspace.complete_root_rehome(root, presentation)?;
    Ok(outcome)
}

fn rehome_root_to_new_surface(
    workspace: &mut Workspace,
    root: RootId,
    current: RootPresentationOwner,
    surface: SurfaceId,
) -> Result<AppliedCommand, CommandError> {
    if workspace.storage.surfaces.contains_key(&surface) {
        return Err(CommandError::SurfaceIdCollision { surface });
    }
    detach_root_presentation(workspace, root, current)?;
    workspace
        .storage
        .surfaces
        .insert(surface, SurfacePresentation::with_main(root));
    Ok(rehome_outcome(root, surface, None, true))
}

fn rehome_root_to_main(
    workspace: &mut Workspace,
    root: RootId,
    current: RootPresentationOwner,
    surface: SurfaceId,
) -> Result<AppliedCommand, CommandError> {
    if current == (RootPresentationOwner::Main { surface }) {
        return Ok(rehome_outcome(root, surface, None, false));
    }
    require_rootless_surface(workspace, surface)?;
    if let RootPresentationOwner::Contained {
        surface: current_surface,
        floating,
    } = current
        && current_surface == surface
    {
        return Err(CommandError::ContainedPromotionRequiresDedicatedCommand { surface, floating });
    }
    detach_root_presentation(workspace, root, current)?;
    let presentation = workspace
        .storage
        .surfaces
        .get_mut(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if let Some(existing) = presentation.main_root {
        return Err(CommandError::SurfaceMainOccupied {
            surface,
            root: existing,
        });
    }
    presentation.main_root = Some(root);
    Ok(rehome_outcome(root, surface, None, true))
}

#[derive(Debug, Clone, Copy)]
struct ContainedRehomeTarget {
    surface: SurfaceId,
    floating: FloatingPresentationId,
    rect: crate::geometry::LogicalRect,
    position: ContainedPosition,
}

fn rehome_root_to_contained(
    workspace: &mut Workspace,
    root: RootId,
    current: RootPresentationOwner,
    target: ContainedRehomeTarget,
) -> Result<AppliedCommand, CommandError> {
    let ContainedRehomeTarget {
        surface,
        floating,
        rect,
        position,
    } = target;
    if !workspace.storage.surfaces.contains_key(&surface) {
        return Err(CommandError::MissingSurface { surface });
    }
    if let RootPresentationOwner::Contained {
        surface: current_surface,
        floating: current_floating,
    } = current
    {
        if floating != current_floating {
            return Err(CommandError::FloatingIdentityWouldChange {
                root,
                existing: current_floating,
                requested: floating,
            });
        }
        if current_surface == surface {
            return Err(CommandError::RehomeMetadataRequiresDedicatedCommand { floating });
        }
    } else if workspace
        .storage
        .contained_floatings
        .contains_key(&floating)
    {
        return Err(CommandError::FloatingIdCollision { floating });
    }

    contained_insertion_index(workspace, surface, floating, position)?;
    detach_root_presentation(workspace, root, current)?;
    if !workspace.storage.surfaces.contains_key(&surface) {
        return Err(CommandError::MissingSurface { surface });
    }
    let insertion_index = contained_insertion_index(workspace, surface, floating, position)?;
    workspace
        .storage
        .contained_floatings
        .insert(floating, ContainedFloating::new(root, rect));
    let presentation = workspace
        .storage
        .surfaces
        .get_mut(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if insertion_index > presentation.contained.len() {
        return Err(CommandError::Invariant {
            stage: "rehome contained at validated roster position",
        });
    }
    presentation.contained.insert(insertion_index, floating);
    Ok(rehome_outcome(root, surface, Some(floating), true))
}

pub(super) fn promote_contained(
    workspace: &mut Workspace,
    source: &NodeSource,
    surface: SurfaceId,
    floating: FloatingPresentationId,
) -> Result<AppliedCommand, CommandError> {
    let (root, _) = validate_root_source(workspace, source)?;
    require_rootless_surface(workspace, surface)?;
    let current = workspace
        .presentation_for_root(root)
        .ok_or(CommandError::Invariant {
            stage: "locate contained presentation before promotion",
        })?;
    if current != (RootPresentationOwner::Contained { surface, floating }) {
        return floating_presentation_mismatch(workspace, floating, root, surface);
    }

    detach_root_presentation(workspace, root, current)?;
    let presentation = workspace
        .storage
        .surfaces
        .get_mut(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if let Some(existing) = presentation.main_root {
        return Err(CommandError::SurfaceMainOccupied {
            surface,
            root: existing,
        });
    }
    presentation.main_root = Some(root);
    workspace.complete_root_rehome(root, RootPresentationOwner::Main { surface })?;
    Ok(AppliedCommand {
        outcome: CommandOutcome::ContainedPromoted {
            surface,
            root,
            floating,
        },
        delta: ItemDelta::None,
    })
}

fn rehome_outcome(
    root: RootId,
    surface: SurfaceId,
    floating: Option<FloatingPresentationId>,
    changed: bool,
) -> AppliedCommand {
    AppliedCommand {
        outcome: CommandOutcome::RootRehomed {
            root,
            surface,
            floating,
            changed,
        },
        delta: ItemDelta::None,
    }
}

pub(super) fn update_contained_rect(
    workspace: &mut Workspace,
    surface: SurfaceId,
    root: RootId,
    floating: FloatingPresentationId,
    expected_rect: crate::geometry::LogicalRect,
    rect: crate::geometry::LogicalRect,
) -> Result<AppliedCommand, CommandError> {
    validate_contained(workspace, surface, root, floating)?;
    let record = workspace
        .storage
        .contained_floatings
        .get_mut(&floating)
        .ok_or(CommandError::MissingFloating { floating })?;
    if record.rect != expected_rect {
        return Err(CommandError::StaleContainedRect {
            floating,
            expected: expected_rect,
            actual: record.rect,
        });
    }
    let changed = record.rect != rect;
    record.rect = rect;
    Ok(AppliedCommand {
        outcome: CommandOutcome::ContainedRectUpdated { floating, changed },
        delta: ItemDelta::None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn update_contained_presentation(
    workspace: &mut Workspace,
    source: &NodeSource,
    floating: FloatingPresentationId,
    expected_rect: crate::geometry::LogicalRect,
    expected_roster: &ContainedRosterSource,
    rect: crate::geometry::LogicalRect,
    position: ContainedPosition,
) -> Result<AppliedCommand, CommandError> {
    let (root, _) = validate_root_source(workspace, source)?;
    let surface = expected_roster.surface();
    let owner = workspace
        .presentation_for_root(root)
        .ok_or(CommandError::Invariant {
            stage: "locate contained presentation before update",
        })?;
    if owner != (RootPresentationOwner::Contained { surface, floating }) {
        return floating_presentation_mismatch(workspace, floating, root, surface);
    }
    validate_contained(workspace, surface, root, floating)?;

    let record = workspace
        .storage
        .contained_floatings
        .get(&floating)
        .ok_or(CommandError::MissingFloating { floating })?;
    if record.rect != expected_rect {
        return Err(CommandError::StaleContainedRect {
            floating,
            expected: expected_rect,
            actual: record.rect,
        });
    }

    let presentation = workspace
        .storage
        .surfaces
        .get(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if presentation.contained.as_slice() != expected_roster.contained() {
        return Err(CommandError::StaleContainedRoster {
            surface,
            expected: expected_roster.contained().to_vec(),
            actual: presentation.contained.clone(),
        });
    }
    let from = presentation
        .contained
        .iter()
        .position(|entry| *entry == floating)
        .ok_or(CommandError::MissingFloating { floating })?;
    let to = contained_reinsertion_index(workspace, surface, floating, from, position)?;
    let rect_changed = expected_rect != rect;
    let order_changed = from != to;

    if rect_changed {
        workspace
            .storage
            .contained_floatings
            .get_mut(&floating)
            .ok_or(CommandError::MissingFloating { floating })?
            .rect = rect;
    }
    if order_changed {
        let presentation = workspace
            .storage
            .surfaces
            .get_mut(&surface)
            .ok_or(CommandError::MissingSurface { surface })?;
        presentation.contained.remove(from);
        presentation.contained.insert(to, floating);
    }

    Ok(AppliedCommand {
        outcome: CommandOutcome::ContainedPresentationUpdated {
            floating,
            from,
            to,
            rect_changed,
            order_changed,
        },
        delta: ItemDelta::None,
    })
}

pub(super) fn raise_contained(
    workspace: &mut Workspace,
    source: &NodeSource,
    floating: FloatingPresentationId,
    expected_roster: &ContainedRosterSource,
) -> Result<AppliedCommand, CommandError> {
    let (root, _) = validate_root_source(workspace, source)?;
    let owner = workspace
        .presentation_for_root(root)
        .ok_or(CommandError::Invariant {
            stage: "locate contained presentation before raise",
        })?;
    let RootPresentationOwner::Contained {
        surface,
        floating: id,
    } = owner
    else {
        return floating_presentation_mismatch(
            workspace,
            floating,
            root,
            expected_roster.surface(),
        );
    };
    if id != floating {
        return floating_presentation_mismatch(workspace, floating, root, surface);
    }
    if expected_roster.surface() != surface {
        return Err(CommandError::ContainedRosterSurfaceMismatch {
            captured_surface: expected_roster.surface(),
            actual_surface: surface,
        });
    }
    validate_contained(workspace, surface, root, floating)?;
    let presentation = workspace
        .storage
        .surfaces
        .get_mut(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if presentation.contained.as_slice() != expected_roster.contained() {
        return Err(CommandError::StaleContainedRoster {
            surface,
            expected: expected_roster.contained().to_vec(),
            actual: presentation.contained.clone(),
        });
    }
    let from = presentation
        .contained
        .iter()
        .position(|entry| *entry == floating)
        .ok_or(CommandError::MissingFloating { floating })?;
    let to = presentation
        .contained
        .len()
        .checked_sub(1)
        .ok_or(CommandError::Invariant {
            stage: "raise contained in non-empty roster",
        })?;
    if from == to {
        return Ok(AppliedCommand {
            outcome: CommandOutcome::ContainedRaised {
                floating,
                from,
                to,
                changed: false,
            },
            delta: ItemDelta::None,
        });
    }
    presentation.contained.remove(from);
    presentation.contained.push(floating);
    Ok(AppliedCommand {
        outcome: CommandOutcome::ContainedRaised {
            floating,
            from,
            to,
            changed: true,
        },
        delta: ItemDelta::None,
    })
}

pub(super) fn remove_empty_root(
    workspace: &mut Workspace,
    source: &NodeSource,
) -> Result<AppliedCommand, CommandError> {
    let (root, root_node) = validate_root_source(workspace, source)?;
    let item_count = workspace.collect_items_in_subtree(root_node).len();
    if item_count != 0 {
        return Err(CommandError::RootNotEmpty {
            root,
            items: item_count,
        });
    }
    retire_root(workspace, root)?;
    Ok(AppliedCommand {
        outcome: CommandOutcome::EmptyRootRemoved { root },
        delta: ItemDelta::None,
    })
}

fn ensure_root_ids_available(workspace: &Workspace, root: RootId) -> Result<(), CommandError> {
    if workspace.storage.roots.contains_key(&root) {
        Err(CommandError::RootIdCollision { root })
    } else {
        Ok(())
    }
}

pub(in crate::graph::operation) fn validate_contained(
    workspace: &Workspace,
    surface: SurfaceId,
    root: RootId,
    floating: FloatingPresentationId,
) -> Result<(), CommandError> {
    let record = workspace
        .storage
        .contained_floatings
        .get(&floating)
        .ok_or(CommandError::MissingFloating { floating })?;
    if record.root != root || contained_surface(workspace, floating) != Some(surface) {
        return floating_presentation_mismatch(workspace, floating, root, surface);
    }
    let presentation = workspace
        .storage
        .surfaces
        .get(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if !presentation.contained.contains(&floating) {
        return Err(CommandError::Invariant {
            stage: "validate contained presentation backlink",
        });
    }
    Ok(())
}

fn require_rootless_surface(workspace: &Workspace, surface: SurfaceId) -> Result<(), CommandError> {
    let presentation = workspace
        .storage
        .surfaces
        .get(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    if let Some(root) = presentation.main_root {
        Err(CommandError::SurfaceMainOccupied { surface, root })
    } else {
        Ok(())
    }
}

fn contained_insertion_index(
    workspace: &Workspace,
    surface: SurfaceId,
    floating: FloatingPresentationId,
    position: ContainedPosition,
) -> Result<usize, CommandError> {
    let presentation = workspace
        .storage
        .surfaces
        .get(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    let anchor = match position {
        ContainedPosition::Front => return Ok(presentation.contained.len()),
        ContainedPosition::Before(anchor) | ContainedPosition::After(anchor) => anchor,
    };
    if anchor == floating {
        return Err(CommandError::ContainedAnchorIsSelf { floating });
    }
    if let Some(index) = presentation
        .contained
        .iter()
        .position(|entry| *entry == anchor)
    {
        let after = usize::from(matches!(position, ContainedPosition::After(_)));
        return index.checked_add(after).ok_or(CommandError::Invariant {
            stage: "calculate contained roster insertion index",
        });
    }
    if let Some(actual_surface) = contained_surface(workspace, anchor) {
        return Err(CommandError::ContainedAnchorOnDifferentSurface {
            anchor,
            expected_surface: surface,
            actual_surface,
        });
    }
    Err(CommandError::MissingContainedAnchor { surface, anchor })
}

fn contained_reinsertion_index(
    workspace: &Workspace,
    surface: SurfaceId,
    floating: FloatingPresentationId,
    from: usize,
    position: ContainedPosition,
) -> Result<usize, CommandError> {
    let presentation = workspace
        .storage
        .surfaces
        .get(&surface)
        .ok_or(CommandError::MissingSurface { surface })?;
    let anchor =
        match position {
            ContainedPosition::Front => {
                return presentation.contained.len().checked_sub(1).ok_or(
                    CommandError::Invariant {
                        stage: "reinsert contained in non-empty roster",
                    },
                );
            }
            ContainedPosition::Before(anchor) | ContainedPosition::After(anchor) => anchor,
        };
    if anchor == floating {
        return Err(CommandError::ContainedAnchorIsSelf { floating });
    }
    if let Some(anchor_index) = presentation
        .contained
        .iter()
        .position(|entry| *entry == anchor)
    {
        let anchor_after_removal = anchor_index - usize::from(anchor_index > from);
        return anchor_after_removal
            .checked_add(usize::from(matches!(position, ContainedPosition::After(_))))
            .ok_or(CommandError::Invariant {
                stage: "calculate contained reinsertion index",
            });
    }
    if let Some(actual_surface) = contained_surface(workspace, anchor) {
        return Err(CommandError::ContainedAnchorOnDifferentSurface {
            anchor,
            expected_surface: surface,
            actual_surface,
        });
    }
    Err(CommandError::MissingContainedAnchor { surface, anchor })
}

fn contained_surface(workspace: &Workspace, floating: FloatingPresentationId) -> Option<SurfaceId> {
    workspace
        .storage
        .surfaces
        .iter()
        .find_map(|(surface, presentation)| {
            presentation
                .contained
                .contains(&floating)
                .then_some(*surface)
        })
}

pub(in crate::graph::operation) fn floating_presentation_mismatch<T>(
    workspace: &Workspace,
    floating: FloatingPresentationId,
    expected_root: RootId,
    expected_surface: SurfaceId,
) -> Result<T, CommandError> {
    let record = workspace
        .storage
        .contained_floatings
        .get(&floating)
        .ok_or(CommandError::MissingFloating { floating })?;
    let actual_surface = contained_surface(workspace, floating).ok_or(CommandError::Invariant {
        stage: "locate contained roster owner",
    })?;
    Err(CommandError::FloatingPresentationMismatch {
        floating,
        expected_root,
        expected_surface,
        actual_root: record.root,
        actual_surface,
    })
}
