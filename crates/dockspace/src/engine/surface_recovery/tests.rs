use super::*;
use crate::graph::command::DockTarget;
use crate::graph::error::{TransactionError, TransactionPreconditionError};
use crate::graph::transaction::WorkspaceTransaction;
use crate::graph::{ContainedFloating, Node, RootRecord, SurfacePresentation, WorkspaceBuilder};
use crate::ids::{ItemId, NodeId};
use crate::policy::{
    DockPolicy, DockPolicySnapshot, DockSurfaceRule, PolicyRejection, PolicyRevision,
};

const SOURCE: SurfaceId = SurfaceId::new(1);
const TARGET: SurfaceId = SurfaceId::new(2);
const MISSING_TARGET: SurfaceId = SurfaceId::new(3);

const MAIN: RootId = RootId::new(10);
const ROOT_A: RootId = RootId::new(11);
const ROOT_B: RootId = RootId::new(12);
const TARGET_MAIN: RootId = RootId::new(20);
const TARGET_EXISTING_ROOT: RootId = RootId::new(21);

const FLOATING_A: FloatingPresentationId = FloatingPresentationId::new(102);
const FLOATING_B: FloatingPresentationId = FloatingPresentationId::new(101);
const TARGET_EXISTING: FloatingPresentationId = FloatingPresentationId::new(201);
const CONVERTED_MAIN: FloatingPresentationId = FloatingPresentationId::new(202);

fn rect(offset: f64) -> LogicalRect {
    LogicalRect::new(offset, offset, 320.0, 240.0).expect("test rectangle must be valid")
}

fn insert_root(builder: &mut WorkspaceBuilder, root: RootId, item: u64) -> NodeId {
    let node = builder.insert_node(Node::tabs([ItemId::new(item)]));
    builder.set_root(root, RootRecord::new(node));
    node
}

fn workspace_with_surfaces(source_main: Option<RootId>, target_main: Option<RootId>) -> Workspace {
    let mut builder = Workspace::builder();
    if let Some(root) = source_main {
        insert_root(&mut builder, root, 1);
    }
    insert_root(&mut builder, ROOT_A, 2);
    insert_root(&mut builder, ROOT_B, 3);
    if let Some(root) = target_main {
        insert_root(&mut builder, root, 4);
    }
    insert_root(&mut builder, TARGET_EXISTING_ROOT, 5);

    builder.set_surface(
        SOURCE,
        source_main.map_or_else(
            SurfacePresentation::rootless,
            SurfacePresentation::with_main,
        ),
    );
    builder.set_surface(
        TARGET,
        target_main.map_or_else(
            SurfacePresentation::rootless,
            SurfacePresentation::with_main,
        ),
    );
    for (surface, floating, root, bounds) in [
        (SOURCE, FLOATING_A, ROOT_A, rect(20.0)),
        (SOURCE, FLOATING_B, ROOT_B, rect(10.0)),
        (TARGET, TARGET_EXISTING, TARGET_EXISTING_ROOT, rect(30.0)),
    ] {
        builder.set_contained_floating(floating, ContainedFloating::new(root, bounds));
        builder
            .attach_contained(surface, floating)
            .expect("fixture surface must exist");
    }
    builder.build().expect("fixture workspace must be valid")
}

fn workspace_with_source(main: Option<RootId>) -> Workspace {
    workspace_with_surfaces(main, Some(TARGET_MAIN))
}

fn scaled_rootless_recovery(
    contained_count: usize,
) -> (Workspace, SurfaceRosterDisposition, SurfaceRosterPlacement) {
    let mut builder = Workspace::builder();
    insert_root(&mut builder, TARGET_MAIN, 1);
    builder.set_surface(SOURCE, SurfacePresentation::rootless());
    builder.set_surface(TARGET, SurfacePresentation::with_main(TARGET_MAIN));
    let mut placements = Vec::with_capacity(contained_count);
    for index in 0..contained_count {
        let ordinal = u64::try_from(index).expect("fixture ordinal fits u64");
        let root = RootId::new(1_000 + ordinal);
        let floating = FloatingPresentationId::new(1_000 + ordinal);
        insert_root(&mut builder, root, 10_000 + ordinal);
        builder
            .set_contained_floating(floating, ContainedFloating::new(root, rect(ordinal as f64)));
        builder
            .attach_contained(SOURCE, floating)
            .expect("scaled source surface exists");
        placements.push(ContainedRootPlacement::new(
            floating,
            root,
            rect(10_000.0 + ordinal as f64),
        ));
    }
    let workspace = builder.build().expect("scaled recovery workspace is valid");
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("scaled source roster is capturable");
    let placement = SurfaceRosterPlacement::new(TARGET, None, placements);
    (workspace, roster, placement)
}

fn contained_placements() -> Vec<ContainedRootPlacement> {
    vec![
        ContainedRootPlacement::new(FLOATING_A, ROOT_A, rect(120.0)),
        ContainedRootPlacement::new(FLOATING_B, ROOT_B, rect(110.0)),
    ]
}

fn converted_main() -> ContainedRootPlacement {
    ContainedRootPlacement::new(CONVERTED_MAIN, MAIN, rect(100.0))
}

fn assert_front_rehome(
    command: &WorkspaceCommand,
    expected_root: RootId,
    expected_floating: FloatingPresentationId,
) {
    assert!(matches!(
        command,
        WorkspaceCommand::RehomeRoot {
            source,
            target: RootPresentationTarget::Contained {
                surface: TARGET,
                floating,
                position: ContainedPosition::Front,
                ..
            },
        } if source.root() == expected_root && *floating == expected_floating
    ));
}

#[test]
fn rooted_recovery_appends_converted_main_then_frozen_contained_roster() {
    let mut workspace = workspace_with_source(Some(MAIN));
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rooted source roster must be capturable");
    let placement =
        SurfaceRosterPlacement::new(TARGET, Some(converted_main()), contained_placements());

    let transaction = roster
        .compile_recovery_placement_transaction(&workspace, &placement)
        .expect("exact rooted roster must compile");
    assert_eq!(transaction.commands().len(), 3);
    assert_front_rehome(&transaction.commands()[0], MAIN, CONVERTED_MAIN);
    assert_front_rehome(&transaction.commands()[1], ROOT_A, FLOATING_A);
    assert_front_rehome(&transaction.commands()[2], ROOT_B, FLOATING_B);

    transaction
        .apply(&mut workspace)
        .expect("rooted recovery must publish atomically");
    assert!(workspace.surface(SOURCE).is_none());
    assert_eq!(
        workspace
            .surface(TARGET)
            .expect("target surface must survive")
            .contained,
        [TARGET_EXISTING, CONVERTED_MAIN, FLOATING_A, FLOATING_B]
    );
}

#[test]
fn rootless_recovery_appends_only_the_frozen_contained_roster() {
    let mut workspace = workspace_with_source(None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rootless source roster must be capturable");
    let placement = SurfaceRosterPlacement::new(TARGET, None, contained_placements());

    let transaction = roster
        .compile_recovery_placement_transaction(&workspace, &placement)
        .expect("exact rootless roster must compile without inventing a main root");
    assert_eq!(transaction.commands().len(), 2);
    assert_front_rehome(&transaction.commands()[0], ROOT_A, FLOATING_A);
    assert_front_rehome(&transaction.commands()[1], ROOT_B, FLOATING_B);

    transaction
        .apply(&mut workspace)
        .expect("rootless recovery must publish atomically");
    assert!(workspace.surface(SOURCE).is_none());
    assert_eq!(
        workspace
            .surface(TARGET)
            .expect("target surface must survive")
            .contained,
        [TARGET_EXISTING, FLOATING_A, FLOATING_B]
    );
}

#[test]
fn complete_recovery_uses_constant_full_item_reconciliation_scans() {
    for contained_count in [16, 128, 1_024] {
        let (mut workspace, roster, placement) = scaled_rootless_recovery(contained_count);
        let transaction = roster
            .compile_recovery_placement_transaction(&workspace, &placement)
            .expect("scaled rootless recovery compiles");
        let command_count = transaction.commands().len();
        let item_count = workspace.item_multiset().len();

        crate::interaction::targeting::resolver::structural_work::reset();
        transaction
            .apply(&mut workspace)
            .expect("scaled rootless recovery publishes atomically");

        let work = crate::interaction::targeting::resolver::structural_work::snapshot();
        assert_eq!(command_count, contained_count);
        assert_eq!(work.transaction_commands, command_count);
        assert!(work.item_multiset_scans <= 4);
        assert!(work.item_multiset_item_visits <= item_count * 4);
        // Actual rehome/canonical effects issue refs without value snapshots.
        assert_eq!(work.root_fingerprint_builds, 0);
        assert_eq!(work.root_fingerprint_node_visits, 0);
    }
}

#[test]
fn rootless_rehome_moves_the_complete_forest_without_a_main_command() {
    let mut workspace = workspace_with_source(None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rootless source roster must be capturable");
    let placement = SurfaceRehomePlacement::new(TARGET, None, contained_placements());

    let transaction = roster
        .compile_rehome_transaction(&workspace, &placement)
        .expect("rootless RehomeAll must compile without inventing a main command");
    assert_eq!(transaction.commands().len(), 2);
    assert_front_rehome(&transaction.commands()[0], ROOT_A, FLOATING_A);
    assert_front_rehome(&transaction.commands()[1], ROOT_B, FLOATING_B);

    transaction
        .apply(&mut workspace)
        .expect("rootless RehomeAll must publish atomically");
    assert!(workspace.surface(SOURCE).is_none());
    assert_eq!(
        workspace
            .surface(TARGET)
            .expect("target surface must survive")
            .contained,
        [TARGET_EXISTING, FLOATING_A, FLOATING_B]
    );
}

#[test]
fn rehome_can_present_the_main_on_an_exact_rootless_target() {
    let mut workspace = workspace_with_surfaces(Some(MAIN), None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rooted source roster must be capturable");
    let placement = SurfaceRehomePlacement::new(
        TARGET,
        Some(SurfaceMainRehome::Present(RootPresentationTarget::Main {
            surface: TARGET,
        })),
        contained_placements(),
    );

    let transaction = roster
        .compile_rehome_transaction(&workspace, &placement)
        .expect("an exact rootless main target must compile");
    assert!(matches!(
        transaction.commands().first(),
        Some(WorkspaceCommand::RehomeRoot {
            source,
            target: RootPresentationTarget::Main { surface: TARGET },
        }) if source == roster.roster().main_source().expect("source main must be frozen")
    ));

    transaction
        .apply(&mut workspace)
        .expect("main presentation plus contained forest must publish atomically");
    assert!(workspace.surface(SOURCE).is_none());
    assert_eq!(
        workspace
            .surface(TARGET)
            .expect("target surface must survive"),
        &SurfacePresentation {
            main_root: Some(MAIN),
            contained: vec![TARGET_EXISTING, FLOATING_A, FLOATING_B],
        }
    );
}

#[test]
fn rehome_can_dock_the_exact_complete_main_payload() {
    let mut workspace = workspace_with_source(Some(MAIN));
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rooted source roster must be capturable");
    let target_tabs = workspace
        .root(TARGET_MAIN)
        .expect("target main root must exist")
        .node;
    let target = DockTarget::Center(
        workspace
            .capture_tab_target(TARGET_MAIN, target_tabs)
            .expect("exact target tabs must be capturable"),
    );
    let placement = SurfaceRehomePlacement::new(
        TARGET,
        Some(SurfaceMainRehome::Dock(target.clone())),
        contained_placements(),
    );

    let transaction = roster
        .compile_rehome_transaction(&workspace, &placement)
        .expect("the exact complete main payload must compile");
    assert!(matches!(
        transaction.commands().first(),
        Some(WorkspaceCommand::Move {
            payload: MovePayload::Tabs(source),
            target: actual,
        }) if source == roster.roster().main_source().expect("source main must be frozen")
            && actual == &target
    ));

    transaction
        .apply(&mut workspace)
        .expect("docked main plus contained forest must publish atomically");
    assert!(workspace.surface(SOURCE).is_none());
    assert!(workspace.root(MAIN).is_none());
    assert_eq!(
        workspace.collect_items_in_subtree(
            workspace
                .root(TARGET_MAIN)
                .expect("target main root must survive")
                .node,
        ),
        [ItemId::new(4), ItemId::new(1)]
    );
    assert_eq!(
        workspace
            .surface(TARGET)
            .expect("target surface must survive")
            .contained,
        [TARGET_EXISTING, FLOATING_A, FLOATING_B]
    );
}

#[test]
fn lifecycle_apply_rejects_an_injected_command_before_mutating_the_roster() {
    let mut workspace = workspace_with_source(Some(MAIN));
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rooted source roster must be capturable");
    let target_tabs = workspace
        .root(TARGET_MAIN)
        .expect("target main root must exist")
        .node;
    let target = DockTarget::Center(
        workspace
            .capture_tab_target(TARGET_MAIN, target_tabs)
            .expect("exact target tabs must be capturable"),
    );
    let transaction = roster
        .compile_rehome_transaction(
            &workspace,
            &SurfaceRehomePlacement::new(
                TARGET,
                Some(SurfaceMainRehome::Dock(target)),
                contained_placements(),
            ),
        )
        .expect("valid RehomeAll must compile");
    let mut forged = transaction.clone();
    forged.commands.push(
        transaction
            .commands()
            .first()
            .expect("main command must exist")
            .clone(),
    );
    let before = workspace.clone();

    assert!(!forged.is_exact_program());
    let error = forged
        .apply(&mut workspace)
        .expect_err("lifecycle authority must reject arbitrary command injection");
    assert!(matches!(
        error,
        TransactionError::Command {
            source: crate::graph::error::CommandError::Invariant {
                stage: "authorize exact surface recovery program",
            },
            ..
        }
    ));
    assert_eq!(workspace, before);
}

#[test]
fn rehome_compile_rejects_missing_mismatched_or_partial_placement() {
    let rooted = workspace_with_source(Some(MAIN));
    let rooted_roster = SurfaceRosterDisposition::capture(&rooted, SOURCE, None)
        .expect("rooted source roster must be capturable");
    let target_tabs = rooted
        .root(TARGET_MAIN)
        .expect("target main root must exist")
        .node;
    let target = DockTarget::Center(
        rooted
            .capture_tab_target(TARGET_MAIN, target_tabs)
            .expect("exact target tabs must be capturable"),
    );

    assert!(
        rooted_roster
            .compile_rehome_transaction(
                &rooted,
                &SurfaceRehomePlacement::new(TARGET, None, contained_placements()),
            )
            .is_none(),
        "a rooted roster requires one explicit main placement"
    );
    assert!(
        rooted_roster
            .compile_rehome_transaction(
                &rooted,
                &SurfaceRehomePlacement::new(
                    MISSING_TARGET,
                    Some(SurfaceMainRehome::Dock(target)),
                    contained_placements(),
                ),
            )
            .is_none(),
        "the explicit dock target must belong to the declared target surface"
    );
    assert!(
        rooted_roster
            .compile_rehome_transaction(
                &rooted,
                &SurfaceRehomePlacement::new(
                    TARGET,
                    Some(SurfaceMainRehome::Present(RootPresentationTarget::Main {
                        surface: TARGET,
                    })),
                    contained_placements(),
                ),
            )
            .is_none(),
        "an occupied main target cannot accept a presented main root"
    );
    assert!(
        rooted_roster
            .compile_rehome_transaction(
                &rooted,
                &SurfaceRehomePlacement::new(
                    TARGET,
                    Some(SurfaceMainRehome::Present(
                        RootPresentationTarget::Contained {
                            surface: MISSING_TARGET,
                            floating: CONVERTED_MAIN,
                            rect: rect(100.0),
                            position: ContainedPosition::Front,
                        }
                    )),
                    contained_placements(),
                ),
            )
            .is_none(),
        "a presentation target cannot be relabeled onto another surface"
    );
    assert!(
        rooted_roster
            .compile_rehome_transaction(
                &rooted,
                &SurfaceRehomePlacement::new(
                    TARGET,
                    Some(SurfaceMainRehome::Present(
                        RootPresentationTarget::Contained {
                            surface: TARGET,
                            floating: CONVERTED_MAIN,
                            rect: rect(100.0),
                            position: ContainedPosition::Front,
                        },
                    )),
                    contained_placements()[..1].to_vec(),
                ),
            )
            .is_none(),
        "every contained root must have a normative placement"
    );

    let rootless = workspace_with_source(None);
    let rootless_roster = SurfaceRosterDisposition::capture(&rootless, SOURCE, None)
        .expect("rootless source roster must be capturable");
    assert!(
        rootless_roster
            .compile_rehome_transaction(
                &rootless,
                &SurfaceRehomePlacement::new(MISSING_TARGET, None, contained_placements(),),
            )
            .is_none(),
        "a rootless source cannot create an absent target surface"
    );
    assert!(
        rootless_roster
            .compile_rehome_transaction(
                &rootless,
                &SurfaceRehomePlacement::new(
                    TARGET,
                    Some(SurfaceMainRehome::Present(RootPresentationTarget::Main {
                        surface: TARGET,
                    })),
                    contained_placements(),
                ),
            )
            .is_none(),
        "a rootless source cannot fabricate a main command"
    );
}

#[test]
fn pending_recovery_keeps_the_first_complete_roster_authority() {
    let mut workspace = workspace_with_source(None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rootless source roster must be capturable");
    let mut state = SurfaceRecoveryState::default();

    assert!(state.defer(roster.clone()));
    assert!(state.defer(roster.clone()));

    WorkspaceTransaction::from_commands([WorkspaceCommand::UpdateContainedRect {
        surface: SOURCE,
        root: ROOT_A,
        floating: FLOATING_A,
        expected_rect: rect(20.0),
        rect: rect(21.0),
    }])
    .apply(&mut workspace, &DockPolicySnapshot::default())
    .expect("fixture geometry mutation must succeed");
    let changed = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("changed source roster must remain capturable");

    assert!(!state.defer(changed.clone()));
    assert!(!state.update_pending_roster(changed));
    assert_eq!(state.pending(SOURCE), Some(&roster));
    assert_eq!(state.first_workspace_mismatch(&workspace), Some(SOURCE));
    assert_eq!(
        state.first_workspace_mismatch_excluding(&workspace, SOURCE),
        None
    );
    assert_eq!(state.complete_pending(SOURCE), Some(roster));
    assert_eq!(state.pending(SOURCE), None);
}

#[test]
fn copied_recovery_commands_cannot_forge_typed_policy_authority() {
    let mut workspace = workspace_with_source(None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rootless source roster must be capturable");
    let transaction = roster
        .compile_recovery_placement_transaction(
            &workspace,
            &SurfaceRosterPlacement::new(TARGET, None, contained_placements()),
        )
        .expect("exact complete roster must compile");

    let mut source_surface = DockSurfaceRule::new();
    source_surface.set_source_enabled(false);
    let mut policy = DockPolicy::new();
    policy.set_surface_rule(SOURCE, source_surface);
    let policy = policy.snapshot(PolicyRevision::new(1));
    let mut ordinary_workspace = workspace.clone();
    let before = ordinary_workspace.clone();
    let error = WorkspaceTransaction::from_commands(transaction.commands().to_vec())
        .apply(&mut ordinary_workspace, &policy)
        .expect_err("copied commands must remain subject to ordinary transaction policy");
    assert!(matches!(
        error,
        crate::graph::error::TransactionError::Command {
            index: 0,
            source: crate::graph::error::CommandError::Policy(
                PolicyRejection::SurfaceSourceDisabled { surface: SOURCE }
            ),
        }
    ));
    assert_eq!(ordinary_workspace, before);

    transaction
        .apply(&mut workspace)
        .expect("the compiler-minted recovery obligation bypasses later user policy");
    assert!(workspace.surface(SOURCE).is_none());
}

#[test]
fn recovery_compile_requires_exact_optional_main_and_complete_roster() {
    let rooted = workspace_with_source(Some(MAIN));
    let rooted_roster = SurfaceRosterDisposition::capture(&rooted, SOURCE, None)
        .expect("rooted source roster must be capturable");
    assert!(
        rooted_roster
            .compile_recovery_placement_transaction(
                &rooted,
                &SurfaceRosterPlacement::new(TARGET, None, contained_placements()),
            )
            .is_none(),
        "a rooted source cannot omit its converted main"
    );
    assert!(
        rooted_roster
            .compile_recovery_placement_transaction(
                &rooted,
                &SurfaceRosterPlacement::new(
                    TARGET,
                    Some(ContainedRootPlacement::new(
                        CONVERTED_MAIN,
                        ROOT_A,
                        rect(100.0),
                    )),
                    contained_placements(),
                ),
            )
            .is_none(),
        "the converted-main placement must name the frozen main root"
    );

    let rootless = workspace_with_source(None);
    let rootless_roster = SurfaceRosterDisposition::capture(&rootless, SOURCE, None)
        .expect("rootless source roster must be capturable");
    assert_eq!(rootless_roster.main_root(), None);
    assert!(
        rootless_roster
            .compile_recovery_placement_transaction(
                &rootless,
                &SurfaceRosterPlacement::new(
                    TARGET,
                    Some(converted_main()),
                    contained_placements(),
                ),
            )
            .is_none(),
        "a rootless source cannot acquire a fabricated converted main"
    );

    let placements = contained_placements();
    for incomplete_or_extra in [
        placements[..1].to_vec(),
        [placements.as_slice(), &placements[..1]].concat(),
    ] {
        assert!(
            rootless_roster
                .compile_recovery_placement_transaction(
                    &rootless,
                    &SurfaceRosterPlacement::new(TARGET, None, incomplete_or_extra),
                )
                .is_none(),
            "the placement must cover every frozen contained member exactly once"
        );
    }
    let mut reordered = placements;
    reordered.reverse();
    assert!(
        rootless_roster
            .compile_recovery_placement_transaction(
                &rootless,
                &SurfaceRosterPlacement::new(TARGET, None, reordered),
            )
            .is_none(),
        "compile must not sort placements back into identity or geometry order"
    );
}

#[test]
fn recovery_compile_rejects_missing_target_and_converted_main_collision() {
    let workspace = workspace_with_source(Some(MAIN));
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rooted source roster must be capturable");
    let before = workspace.clone();

    assert!(
        roster
            .compile_recovery_placement_transaction(
                &workspace,
                &SurfaceRosterPlacement::new(
                    MISSING_TARGET,
                    Some(converted_main()),
                    contained_placements(),
                ),
            )
            .is_none()
    );
    assert!(
        roster
            .compile_recovery_placement_transaction(
                &workspace,
                &SurfaceRosterPlacement::new(
                    TARGET,
                    Some(ContainedRootPlacement::new(
                        TARGET_EXISTING,
                        MAIN,
                        rect(100.0),
                    )),
                    contained_placements(),
                ),
            )
            .is_none()
    );
    assert_eq!(workspace, before, "compile rejection must not mutate state");
}

#[test]
fn recovery_compile_rejects_stale_frozen_source_geometry() {
    let mut workspace = workspace_with_source(None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rootless source roster must be capturable");

    WorkspaceTransaction::from_commands([WorkspaceCommand::UpdateContainedRect {
        surface: SOURCE,
        root: ROOT_A,
        floating: FLOATING_A,
        expected_rect: rect(20.0),
        rect: rect(21.0),
    }])
    .apply(&mut workspace, &DockPolicySnapshot::default())
    .expect("fixture geometry mutation must succeed");
    let before_compile = workspace.clone();

    assert!(!roster.matches_workspace(&workspace));
    assert!(
        roster
            .compile_recovery_placement_transaction(
                &workspace,
                &SurfaceRosterPlacement::new(TARGET, None, contained_placements()),
            )
            .is_none()
    );
    assert_eq!(workspace, before_compile);
}

#[test]
fn compiled_recovery_rejects_a_later_roster_raise_before_staging_commands() {
    let mut workspace = workspace_with_source(None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rootless source roster must be capturable");
    let transaction = roster
        .compile_recovery_placement_transaction(
            &workspace,
            &SurfaceRosterPlacement::new(TARGET, None, contained_placements()),
        )
        .expect("initial exact roster must compile");
    let source_node = workspace.root(ROOT_A).expect("root A must exist").node;
    let source = workspace
        .capture_node_source(ROOT_A, source_node)
        .expect("root A source must be capturable");
    let expected_roster = workspace
        .capture_contained_roster(SOURCE)
        .expect("source roster must be capturable");
    WorkspaceTransaction::from_commands([WorkspaceCommand::RaiseContained {
        source,
        floating: FLOATING_A,
        expected_roster,
    }])
    .apply(&mut workspace, &DockPolicySnapshot::default())
    .expect("fixture raise must succeed");
    let before_recovery = workspace.clone();

    let error = transaction
        .apply(&mut workspace)
        .expect_err("a delayed recovery must reject the changed roster order");
    assert_eq!(
        error,
        TransactionError::Precondition {
            index: 0,
            source: TransactionPreconditionError::StaleSurfaceRoster { surface: SOURCE },
        }
    );
    assert_eq!(workspace, before_recovery);
}

#[test]
fn compiled_recovery_rejects_a_later_rect_update_before_staging_commands() {
    let mut workspace = workspace_with_source(None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rootless source roster must be capturable");
    let transaction = roster
        .compile_recovery_placement_transaction(
            &workspace,
            &SurfaceRosterPlacement::new(TARGET, None, contained_placements()),
        )
        .expect("initial exact roster must compile");
    WorkspaceTransaction::from_commands([WorkspaceCommand::UpdateContainedRect {
        surface: SOURCE,
        root: ROOT_A,
        floating: FLOATING_A,
        expected_rect: rect(20.0),
        rect: rect(21.0),
    }])
    .apply(&mut workspace, &DockPolicySnapshot::default())
    .expect("fixture geometry update must succeed");
    let before_recovery = workspace.clone();

    let error = transaction
        .apply(&mut workspace)
        .expect_err("a delayed recovery must reject changed source geometry");
    assert_eq!(
        error,
        TransactionError::Precondition {
            index: 0,
            source: TransactionPreconditionError::StaleSurfaceRoster { surface: SOURCE },
        }
    );
    assert_eq!(workspace, before_recovery);
}

#[test]
fn source_roster_precondition_does_not_reject_an_unrelated_surface_change() {
    let mut workspace = workspace_with_source(None);
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rootless source roster must be capturable");
    let transaction = roster
        .compile_recovery_placement_transaction(
            &workspace,
            &SurfaceRosterPlacement::new(TARGET, None, contained_placements()),
        )
        .expect("initial exact roster must compile");
    WorkspaceTransaction::from_commands([WorkspaceCommand::UpdateContainedRect {
        surface: TARGET,
        root: TARGET_EXISTING_ROOT,
        floating: TARGET_EXISTING,
        expected_rect: rect(30.0),
        rect: rect(31.0),
    }])
    .apply(&mut workspace, &DockPolicySnapshot::default())
    .expect("unrelated target geometry update must succeed");

    transaction
        .apply(&mut workspace)
        .expect("the source-scoped roster precondition must remain satisfied");
    assert_eq!(
        workspace
            .contained_floating(TARGET_EXISTING)
            .expect("existing target floating must survive")
            .rect,
        rect(31.0)
    );
    assert_eq!(
        workspace
            .surface(TARGET)
            .expect("target surface must survive")
            .contained,
        [TARGET_EXISTING, FLOATING_A, FLOATING_B]
    );
}

#[test]
fn stale_final_member_rolls_back_the_complete_recovery_candidate() {
    let mut workspace = workspace_with_source(Some(MAIN));
    let roster = SurfaceRosterDisposition::capture(&workspace, SOURCE, None)
        .expect("rooted source roster must be capturable");
    let transaction = roster
        .compile_recovery_placement_transaction(
            &workspace,
            &SurfaceRosterPlacement::new(TARGET, Some(converted_main()), contained_placements()),
        )
        .expect("initial exact roster must compile");

    let tabs = workspace
        .root(ROOT_B)
        .expect("floating B root must exist")
        .node;
    let target = workspace
        .capture_tab_target(ROOT_B, tabs)
        .expect("floating B tabs must be capturable");
    WorkspaceTransaction::from_commands([WorkspaceCommand::Open {
        item: ItemId::new(999),
        target: DockTarget::Center(target),
    }])
    .apply(&mut workspace, &DockPolicySnapshot::default())
    .expect("fixture topology mutation must succeed");
    let before_recovery = workspace.clone();

    let error = transaction
        .apply(&mut workspace)
        .expect_err("the final frozen source must now be stale");
    assert!(matches!(
        error,
        TransactionError::Precondition {
            index: 0,
            source: TransactionPreconditionError::StaleSurfaceRoster { surface: SOURCE },
        }
    ));
    assert_eq!(
        workspace, before_recovery,
        "staging converted main and A must not leak when B rejects"
    );
}
