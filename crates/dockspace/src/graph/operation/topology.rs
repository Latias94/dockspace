use super::*;
use crate::graph::normalized_weight_sum;
use crate::model::DockspaceGridShares;

mod payload;
mod roots;
mod tabs;

pub(super) use payload::{detach_node, moves_central_tab_contents, remove_item};
use payload::{move_payload, open};
use roots::{
    attach_empty_surface, create_contained_root, create_surface_root, install_main_root,
    promote_contained, raise_contained, rehome_root, remove_empty_root, retire_empty_surface,
    update_contained_presentation, update_contained_rect,
};
pub(super) use roots::{floating_presentation_mismatch, validate_contained};
use tabs::{reorder, set_item_visibility};
pub(super) use tabs::{select, select_item};

/// Concrete topology changes produced by one completed move.
#[derive(Default)]
pub(super) struct MoveEffects {
    pub(super) inserted_split: Option<NodeId>,
    pub(super) retired_source_surface: Option<SurfaceId>,
}

pub(super) fn apply_command(
    workspace: &mut Workspace,
    authority: TransactionAuthority<'_>,
    command: &WorkspaceCommand,
) -> Result<(AppliedCommand, MoveEffects), CommandError> {
    if let TransactionAuthority::Policy(policy) = authority {
        if matches!(command, WorkspaceCommand::Move { .. }) {
            policy.check_arrangement_unlocked()?;
        } else {
            authorize_workspace_command(workspace, policy, command)?;
        }
    }
    let result = match command {
        WorkspaceCommand::Select { source } => select(workspace, source),
        WorkspaceCommand::SelectItem { source } => select_item(workspace, source),
        WorkspaceCommand::SetItemVisibility { source, visible } => {
            set_item_visibility(workspace, source, *visible)
        }
        WorkspaceCommand::Reorder {
            source,
            insertion_index,
        } => reorder(workspace, source, *insertion_index),
        WorkspaceCommand::Open { item, target } => open(workspace, *item, target),
        WorkspaceCommand::Move { payload, target } => {
            let policy = match authority {
                TransactionAuthority::Policy(policy) => Some(policy),
                TransactionAuthority::SurfaceRecovery => None,
            };
            return move_payload(workspace, policy, payload, target);
        }
        WorkspaceCommand::ResizeTracks { tracks } => resize_tracks(workspace, tracks),
        WorkspaceCommand::AttachEmptySurface { surface, root } => {
            attach_empty_surface(workspace, *surface, *root)
        }
        WorkspaceCommand::RetireEmptySurface { surface } => {
            retire_empty_surface(workspace, *surface)
        }
        WorkspaceCommand::CreateSurfaceRoot {
            surface,
            root,
            content,
        } => create_surface_root(workspace, *surface, *root, content),
        WorkspaceCommand::CreateContainedRoot {
            surface,
            root,
            floating,
            rect,
            position,
            content,
        } => create_contained_root(
            workspace, *surface, *root, *floating, *rect, *position, content,
        ),
        WorkspaceCommand::InstallMainRoot {
            surface,
            root,
            content,
        } => install_main_root(workspace, *surface, *root, content),
        WorkspaceCommand::RehomeRoot { source, target } => rehome_root(workspace, source, *target),
        WorkspaceCommand::PromoteContained {
            source,
            surface,
            floating,
        } => promote_contained(workspace, source, *surface, *floating),
        WorkspaceCommand::UpdateContainedRect {
            surface,
            root,
            floating,
            expected_rect,
            rect,
        } => update_contained_rect(workspace, *surface, *root, *floating, *expected_rect, *rect),
        WorkspaceCommand::UpdateContainedPresentation {
            source,
            floating,
            expected_rect,
            expected_roster,
            rect,
            position,
        } => update_contained_presentation(
            workspace,
            source,
            *floating,
            *expected_rect,
            expected_roster,
            *rect,
            *position,
        ),
        WorkspaceCommand::RaiseContained {
            source,
            floating,
            expected_roster,
        } => raise_contained(workspace, source, *floating, expected_roster),
        WorkspaceCommand::RemoveEmptyRoot { source } => remove_empty_root(workspace, source),
    };
    let applied = result?;
    if let ItemDelta::Open(item) = applied.delta {
        workspace.issue_open_item(item)?;
    }
    Ok((applied, MoveEffects::default()))
}

fn axis_is_equal_default(weights: &[SplitWeight]) -> bool {
    weights
        .first()
        .is_some_and(|first| weights.iter().all(|weight| weight == first))
}

fn grid_resize_changed_axes(
    resize: &TrackResize,
    current: Option<&DockspaceGridShares>,
    proposed: &DockspaceGridShares,
) -> [bool; 2] {
    let effective = current.filter(|shares| {
        resize.grid_basis().is_none_or(|basis| {
            shares.row_weights().len() == basis.rows()
                && shares.column_weights().len() == basis.columns()
        })
    });
    let changed_axis = |axis, current: Option<&[SplitWeight]>, proposed: &[SplitWeight]| {
        current.map_or_else(
            || !axis_is_equal_default(proposed) || resize.materialized_axis() == Some(axis),
            |current| current != proposed,
        )
    };
    [
        changed_axis(
            Axis::Horizontal,
            effective.map(DockspaceGridShares::column_weights),
            proposed.column_weights(),
        ),
        changed_axis(
            Axis::Vertical,
            effective.map(DockspaceGridShares::row_weights),
            proposed.row_weights(),
        ),
    ]
}

pub(crate) fn validate_track_resizes(
    workspace: &Workspace,
    policy: &DockPolicySnapshot,
    tracks: &[TrackResize],
) -> Result<Vec<(NodeId, bool)>, CommandError> {
    let validated = validate_track_resizes_structure(workspace, tracks)?;
    for (resize, (_, changed)) in tracks.iter().zip(&validated) {
        if !changed {
            continue;
        }
        let source = resize.source();
        let surface = workspace
            .presentation_for_root(source.root())
            .map(|owner| match owner {
                RootPresentationOwner::Main { surface }
                | RootPresentationOwner::Contained { surface, .. } => surface,
            });
        let axes = match (workspace.node(source.node()), resize.weights()) {
            (Some(Node::Split { axis, .. }), TrackWeights::Split(_)) => [Some(*axis), None],
            (
                Some(Node::Grid {
                    shares: current, ..
                }),
                TrackWeights::Grid(shares),
            ) => {
                let [horizontal, vertical] =
                    grid_resize_changed_axes(resize, current.as_ref(), shares);
                [
                    horizontal.then_some(Axis::Horizontal),
                    vertical.then_some(Axis::Vertical),
                ]
            }
            _ => {
                return Err(CommandError::Invariant {
                    stage: "authorize structurally validated track resize",
                });
            }
        };
        for axis in axes.into_iter().flatten() {
            evaluate_policy(
                policy,
                &DockPolicyRequest::Resize(DockResizePolicyRequest::new(
                    source.root(),
                    axis,
                    surface,
                )),
            )?;
        }
    }
    Ok(validated)
}

pub(super) fn validate_track_resizes_structure(
    workspace: &Workspace,
    tracks: &[TrackResize],
) -> Result<Vec<(NodeId, bool)>, CommandError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut validated = Vec::with_capacity(tracks.len());
    for resize in tracks {
        let source = resize.source();
        validate_node_source(workspace, source)?;
        let node = source.node();
        if !seen.insert(node) {
            return Err(CommandError::DuplicateTrackResize { node });
        }
        let current = workspace.node(node).ok_or(CommandError::MissingNode {
            role: ReferenceRole::Source,
            node,
        })?;
        let changed = match (current, resize.weights()) {
            (
                Node::Split {
                    children,
                    weights: current,
                    ..
                },
                TrackWeights::Split(weights),
            ) => {
                if children.len() != weights.len() {
                    return Err(CommandError::SplitWeightCountMismatch {
                        split: node,
                        children: children.len(),
                        weights: weights.len(),
                    });
                }
                for (index, weight) in weights.iter().enumerate() {
                    SplitWeight::new(weight.get()).map_err(|source| {
                        CommandError::InvalidTrackWeight {
                            node,
                            index,
                            source,
                        }
                    })?;
                }
                let sum = normalized_weight_sum(weights.iter().map(|weight| weight.get()));
                if !sum.is_finite() || (sum - 1.0).abs() > NORMALIZED_WEIGHT_TOLERANCE {
                    return Err(CommandError::SplitWeightsNotNormalized { split: node, sum });
                }
                current != weights
            }
            (
                Node::Grid {
                    shape,
                    children,
                    shares: current,
                    ..
                },
                TrackWeights::Grid(shares),
            ) => {
                shares
                    .validate_for(*shape, children.len())
                    .map_err(|source| CommandError::InvalidGrid { node, source })?;
                if let Some(basis) = resize.grid_basis() {
                    if basis.children() != children.as_slice() {
                        return Err(CommandError::GridResizeBasisMismatch { node });
                    }
                    if basis.rows() != shares.row_weights().len()
                        || basis.columns() != shares.column_weights().len()
                    {
                        return Err(CommandError::InvalidGrid {
                            node,
                            source: crate::model::DockspaceGridError::ShareShapeMismatch {
                                expected_rows: basis.rows(),
                                expected_columns: basis.columns(),
                                rows: shares.row_weights().len(),
                                columns: shares.column_weights().len(),
                            },
                        });
                    }
                }
                grid_resize_changed_axes(resize, current.as_ref(), shares)
                    .into_iter()
                    .any(|changed| changed)
            }
            _ => return Err(CommandError::TrackOwnerKindMismatch { node }),
        };
        validated.push((node, changed));
    }
    Ok(validated)
}

fn resize_tracks(
    workspace: &mut Workspace,
    tracks: &[TrackResize],
) -> Result<AppliedCommand, CommandError> {
    let validated = validate_track_resizes_structure(workspace, tracks)?;
    for (resize, (_, changed)) in tracks.iter().zip(&validated) {
        if !changed {
            continue;
        }
        workspace.begin_root_edit(resize.source().root());
        match (
            workspace.storage.nodes.get_mut(resize.source().node()),
            resize.weights(),
        ) {
            (
                Some(Node::Split {
                    weights: current, ..
                }),
                TrackWeights::Split(weights),
            ) => current.clone_from(weights),
            (
                Some(Node::Grid {
                    shares: current, ..
                }),
                TrackWeights::Grid(shares),
            ) => *current = Some(shares.clone()),
            _ => {
                return Err(CommandError::Invariant {
                    stage: "apply validated track resize batch",
                });
            }
        }
    }
    let changed_roots = tracks
        .iter()
        .zip(&validated)
        .filter_map(|(resize, (_, changed))| changed.then_some(resize.source().root()))
        .collect::<BTreeSet<_>>();
    for root in changed_roots {
        workspace.complete_root_change(root)?;
        workspace.complete_root_structure(root)?;
    }
    Ok(AppliedCommand {
        outcome: CommandOutcome::TracksResized {
            tracks: validated.iter().map(|(node, _)| *node).collect(),
            changed: validated.iter().any(|(_, changed)| *changed),
        },
        delta: ItemDelta::None,
    })
}
