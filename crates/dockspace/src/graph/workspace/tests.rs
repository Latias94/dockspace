use super::WorkspaceIndex;
use crate::engine::transition::WorkspaceVersion;
use crate::graph::command::{DockFraction, Edge};
use crate::graph::error::{CommandError, ReferenceRole};
use crate::graph::{Axis, Node, RootRecord, SurfacePresentation, Workspace, WorkspaceBuilder};
use crate::ids::{ItemId, NodeId, RootId, SurfaceId, WorkspaceEpoch, WorkspaceRevision};
use crate::policy::DockTargetRuleKey;

fn index_version(revision: u64) -> WorkspaceVersion {
    WorkspaceVersion::new(WorkspaceEpoch::new(9), WorkspaceRevision::new(revision))
}

fn indexed_split_fixture() -> (Workspace, RootId, NodeId, NodeId, NodeId) {
    let root = RootId::new(1);
    let mut builder = Workspace::builder();
    let left = builder.insert_node(Node::tabs([ItemId::new(1)]));
    let right = builder.insert_node(Node::tabs([ItemId::new(2)]));
    let split = builder.insert_node(
        Node::equal_split(Axis::Horizontal, [left, right])
            .expect("two children form a valid split"),
    );
    builder.set_root(root, RootRecord::new(split).with_central(left));
    builder.set_surface(SurfaceId::new(1), SurfacePresentation::with_main(root));
    (
        builder.build().expect("fixture should validate"),
        root,
        split,
        left,
        right,
    )
}

#[test]
fn workspace_index_rejects_cross_revision_reuse_after_topology_changes() {
    let (workspace, root, split, left, right) = indexed_split_fixture();
    let first_version = index_version(1);
    let next_version = index_version(2);
    let first_index =
        WorkspaceIndex::build(&workspace, first_version).expect("first index should derive");
    let old_target = first_index
        .capture_tab_target(&workspace, first_version, root, left)
        .expect("first target should capture");

    let mut changed = workspace.clone().into_builder();
    *changed
        .draft_mut()
        .nodes
        .get_mut(split)
        .expect("fixture split should remain live") =
        Node::equal_split(Axis::Vertical, [right, left]).expect("changed topology remains valid");
    let changed = changed.build().expect("changed fixture should validate");

    assert!(matches!(
        first_index.capture_tab_target(&changed, next_version, root, left),
        Err(CommandError::Invariant {
            stage: "use workspace index for a different revision"
        })
    ));
    assert!(matches!(
        changed.verify_reference(
            root,
            left,
            &old_target.reference,
            ReferenceRole::Target,
        ),
        Err(CommandError::StaleNode { node, .. }) if node == left
    ));

    let next_index =
        WorkspaceIndex::build(&changed, next_version).expect("replacement index should derive");
    let next_target = next_index
        .capture_tab_target(&changed, next_version, root, left)
        .expect("replacement target should capture");
    assert_ne!(old_target.reference, next_target.reference);
}

#[test]
fn workspace_index_replaces_presentation_owner_facts_atomically() {
    let (workspace, root, _, left, _) = indexed_split_fixture();
    let first_version = index_version(1);
    let next_version = index_version(2);
    let first_index =
        WorkspaceIndex::build(&workspace, first_version).expect("first index should derive");
    let old_target = first_index
        .capture_tab_target(&workspace, first_version, root, left)
        .expect("first target should capture");
    assert_eq!(old_target.surface(), SurfaceId::new(1));

    let mut changed = workspace.clone().into_builder();
    changed.draft_mut().surfaces.clear();
    changed
        .draft_mut()
        .surfaces
        .insert(SurfaceId::new(2), SurfacePresentation::with_main(root));
    let changed = changed.build().expect("rehome fixture should validate");
    let next_index =
        WorkspaceIndex::build(&changed, next_version).expect("replacement index should derive");
    let next_target = next_index
        .capture_tab_target(&changed, next_version, root, left)
        .expect("replacement target should capture");

    assert_eq!(next_target.surface(), SurfaceId::new(2));
    assert!(matches!(
        changed.verify_reference(
            root,
            left,
            &old_target.reference,
            ReferenceRole::Target,
        ),
        Err(CommandError::StaleNode { node, .. }) if node == left
    ));
}

#[test]
fn workspace_index_builds_every_root_once_and_visits_each_member_once() {
    let mut builder = Workspace::builder();
    for offset in 0_u64..4 {
        let left = builder.insert_node(Node::tabs([ItemId::new(offset * 2 + 1)]));
        let right = builder.insert_node(Node::tabs([ItemId::new(offset * 2 + 2)]));
        let split = builder.insert_node(
            Node::equal_split(Axis::Horizontal, [left, right])
                .expect("two children form a valid split"),
        );
        let root = RootId::new(offset + 1);
        builder.set_root(root, RootRecord::new(split).with_central(left));
        builder.set_surface(
            SurfaceId::new(offset + 1),
            SurfacePresentation::with_main(root),
        );
    }
    let workspace = builder.build().expect("multi-root fixture should validate");
    let root_count = workspace.roots().count();
    let node_count = workspace.nodes().count();

    crate::interaction::targeting::resolver::structural_work::reset();
    WorkspaceIndex::build(&workspace, index_version(1)).expect("multi-root index should derive");
    let work = crate::interaction::targeting::resolver::structural_work::snapshot();

    assert_eq!(work.root_fingerprint_builds, root_count);
    assert_eq!(work.root_fingerprint_node_visits, node_count);
}

#[test]
fn selection_rebinds_semantics_without_rebuilding_membership_or_layout() {
    let root = RootId::new(1);
    let other_root = RootId::new(2);
    let mut builder = Workspace::builder();
    let tabs = builder.insert_node(Node::tabs([ItemId::new(1), ItemId::new(2)]));
    let other = builder.insert_node(Node::tabs([ItemId::new(3)]));
    builder.set_root(root, RootRecord::new(tabs));
    builder.set_root(other_root, RootRecord::new(other));
    builder.set_surface(SurfaceId::new(1), SurfacePresentation::with_main(root));
    builder.set_surface(
        SurfaceId::new(2),
        SurfacePresentation::with_main(other_root),
    );
    let mut workspace = builder.build().unwrap();
    let index = WorkspaceIndex::build(&workspace, index_version(1)).unwrap();
    let body = std::sync::Arc::clone(workspace.root_structure(root).unwrap());
    crate::presentation::layout::measure_root_minimums(
        &workspace,
        root,
        &std::collections::BTreeMap::from([(
            tabs,
            crate::geometry::LogicalSize::new(4.0, 3.0).unwrap(),
        )]),
        crate::presentation::layout::LayoutMetrics::new(1.0).unwrap(),
    )
    .unwrap();
    let source = workspace
        .capture_item_source(root, tabs, ItemId::new(2))
        .unwrap();
    crate::graph::transaction::WorkspaceTransaction::from_commands([
        crate::graph::command::WorkspaceCommand::Select {
            source: source
                .as_tab_source()
                .expect("fixture owns an inline item tab"),
        },
    ])
    .apply(
        &mut workspace,
        &crate::policy::DockPolicySnapshot::default(),
    )
    .unwrap();

    crate::interaction::targeting::resolver::structural_work::reset();
    let rebound = index
        .after_selection(&workspace, index_version(2), root, tabs)
        .unwrap();
    let work = crate::interaction::targeting::resolver::structural_work::snapshot();
    assert_eq!(work.root_fingerprint_builds, 0);
    assert_eq!(work.root_fingerprint_node_visits, 0);
    assert!(std::sync::Arc::ptr_eq(
        &index.roots[&root].members,
        &rebound.roots[&root].members,
    ));
    assert!(std::sync::Arc::ptr_eq(
        &body,
        workspace.root_structure(root).unwrap(),
    ));
    assert!(std::sync::Arc::ptr_eq(
        &index.root_fingerprint(other_root).unwrap().0,
        &rebound.root_fingerprint(other_root).unwrap().0,
    ));
    let previous = index.root_fingerprint(root).unwrap();
    let current = rebound
        .at_version(index_version(2))
        .unwrap()
        .root_fingerprint(root)
        .unwrap();
    assert_ne!(previous, current);
    assert!(previous.presentation_structure_eq(current));
    assert_eq!(current, &workspace.root_fingerprint(root).unwrap());
    assert_eq!(index.version(), index_version(1));
    assert_eq!(rebound.version(), index_version(2));
}

#[test]
fn indexed_membership_keeps_foreign_root_nodes_out_of_target_capture() {
    let mut builder = Workspace::builder();
    let first = builder.insert_node(Node::tabs([ItemId::new(1)]));
    let second = builder.insert_node(Node::tabs([ItemId::new(2)]));
    let first_root = RootId::new(1);
    let second_root = RootId::new(2);
    builder.set_root(first_root, RootRecord::new(first));
    builder.set_root(second_root, RootRecord::new(second));
    builder.set_surface(
        SurfaceId::new(1),
        SurfacePresentation::with_main(first_root),
    );
    builder.set_surface(
        SurfaceId::new(2),
        SurfacePresentation::with_main(second_root),
    );
    let workspace = builder.build().unwrap();
    let version = index_version(1);
    let index = WorkspaceIndex::build(&workspace, version).unwrap();
    let view = index.at_version(version).unwrap();

    assert!(view.root_contains_node(first_root, first));
    assert!(view.root_contains_node(second_root, second));
    assert!(!view.root_contains_node(first_root, second));
    assert!(matches!(
        index.capture_tab_target(&workspace, version, first_root, second),
        Err(CommandError::NodeOutsideRoot {
            role: ReferenceRole::Target,
            root,
            node,
        }) if root == first_root && node == second
    ));
}

#[test]
fn indexed_scene_targets_preserve_checked_capture_semantics() {
    let (workspace, root, _, left, _) = indexed_split_fixture();
    let version = index_version(1);
    let index = WorkspaceIndex::build(&workspace, version).expect("index should derive");
    let fraction = DockFraction::new(0.3).expect("fixture fraction should be valid");

    assert_eq!(
        index
            .capture_tab_target(&workspace, version, root, left)
            .expect("indexed tab target should capture"),
        workspace
            .capture_tab_target(root, left)
            .expect("checked tab target should capture"),
    );
    for edge in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
        assert_eq!(
            index
                .capture_inner_edge_target(&workspace, version, root, left, edge, fraction)
                .expect("indexed inner target should capture"),
            workspace
                .capture_inner_edge_target(root, left, edge, fraction)
                .expect("checked inner target should capture"),
        );
        assert_eq!(
            index
                .capture_outer_edge_target(&workspace, version, root, edge, fraction)
                .expect("indexed outer target should capture"),
            workspace
                .capture_outer_edge_target(root, edge, fraction)
                .expect("checked outer target should capture"),
        );
    }
}

#[test]
fn pane_local_target_capture_accepts_only_an_empty_central_leaf_without_selection() {
    let root = RootId::new(1);
    let surface = SurfaceId::new(1);
    let mut builder = WorkspaceBuilder::new();
    let tabs = builder.insert_node(Node::tabs_with_selection([ItemId::new(1)], None));
    builder.set_root(root, RootRecord::new(tabs));
    builder.set_surface(surface, SurfacePresentation::with_main(root));
    let fraction = DockFraction::new(0.5).expect("test fraction is valid");

    assert!(matches!(
        super::pane_local_target_rule(builder.draft(), root, tabs, false),
        Err(CommandError::TargetTabsUnselected { tabs: actual }) if actual == tabs
    ));
    assert!(builder.build().is_err());

    let mut builder = WorkspaceBuilder::new();
    let empty_central = builder.insert_node(Node::tabs([]));
    builder.set_root(
        root,
        RootRecord::new(empty_central).with_central(empty_central),
    );
    builder.set_surface(surface, SurfacePresentation::with_main(root));
    let workspace = builder.build().unwrap();
    assert_eq!(
        workspace
            .capture_tab_target(root, empty_central)
            .unwrap()
            .rule(),
        DockTargetRuleKey::Root(root)
    );
    assert_eq!(
        workspace
            .capture_inner_edge_target(root, empty_central, Edge::Left, fraction)
            .unwrap()
            .rule(),
        DockTargetRuleKey::Root(root)
    );
    assert_eq!(
        workspace
            .capture_outer_edge_target(root, Edge::Left, fraction)
            .unwrap()
            .rule(),
        DockTargetRuleKey::Root(root)
    );
}

#[test]
fn item_source_lookup_finds_the_exact_owner_across_multiple_roots() {
    let first_root = RootId::new(1);
    let second_root = RootId::new(2);
    let mut builder = Workspace::builder();
    let first_tabs = builder.insert_node(Node::tabs([ItemId::new(1)]));
    let second_tabs = builder.insert_node(Node::tabs([ItemId::new(2), ItemId::new(3)]));
    builder.set_root(first_root, RootRecord::new(first_tabs));
    builder.set_root(second_root, RootRecord::new(second_tabs));
    builder.set_surface(
        SurfaceId::new(1),
        SurfacePresentation::with_main(first_root),
    );
    builder.set_surface(
        SurfaceId::new(2),
        SurfacePresentation::with_main(second_root),
    );
    let workspace = builder.build().expect("test workspace is valid");

    let source = workspace
        .capture_item_source_by_id(ItemId::new(3))
        .expect("source capture is valid")
        .expect("item is present");
    assert_eq!(source.root(), second_root);
    assert_eq!(source.tabs(), Some(second_tabs));
    assert_eq!(source.item(), ItemId::new(3));
    assert_eq!(
        workspace
            .capture_item_source_by_id(ItemId::new(99))
            .expect("a missing item is not an invalid capture"),
        None
    );
}
