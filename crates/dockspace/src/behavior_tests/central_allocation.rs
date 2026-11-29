//! Internal allocation fingerprints, snapshots, and topology transitions.

use crate::geometry::LogicalRect;
use crate::model::{
    DockspaceAxis, DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout,
    FloatingPresentationId, ItemId, RootAllocation, RootId, SurfaceId,
};

const SURFACE: SurfaceId = SurfaceId::new(1);
const ROOT: RootId = RootId::new(1);
const FIRST: ItemId = ItemId::new(1);
const MIDDLE: ItemId = ItemId::new(2);
const LAST: ItemId = ItemId::new(3);
const NESTED: ItemId = ItemId::new(4);

fn weighted_layout(
    allocation: RootAllocation,
    axis: DockspaceAxis,
    empty: bool,
    nested: bool,
) -> DockspaceLayout {
    let anchor = DockspaceNode::central_tabs(if empty { Vec::new() } else { vec![MIDDLE] });
    let middle = if nested {
        let perpendicular = match axis {
            DockspaceAxis::Horizontal => DockspaceAxis::Vertical,
            DockspaceAxis::Vertical => DockspaceAxis::Horizontal,
        };
        DockspaceNode::equal_split(perpendicular, [anchor, DockspaceNode::tabs([NESTED])]).unwrap()
    } else {
        anchor
    };
    let content = DockspaceNode::split(
        axis,
        [
            (DockspaceNode::tabs([FIRST]), 1.0),
            (middle, 2.0),
            (DockspaceNode::tabs([LAST]), 1.0),
        ],
    )
    .unwrap();
    DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(ROOT, content).allocation(allocation),
    )])
    .unwrap()
}

#[test]
fn changing_only_allocation_invalidates_presented_structure_fingerprints() {
    let layout = weighted_layout(
        RootAllocation::Weighted,
        DockspaceAxis::Horizontal,
        false,
        false,
    );
    let original = layout.into_workspace();
    let record = *original.root(ROOT).unwrap();
    let mut draft = original.clone().into_builder();
    draft.set_root(ROOT, record.with_allocation(RootAllocation::PreferCentral));
    let changed = draft.build().unwrap();
    let before = original.root_fingerprint(ROOT).unwrap();
    let after = changed.root_fingerprint(ROOT).unwrap();
    assert!(!before.presentation_structure_eq(&after));
    assert!(!before.presentation_topology_eq(&after));
    assert_ne!(before, after);
    assert_eq!(original.item_multiset(), changed.item_multiset());
    assert_eq!(
        original.root(ROOT).unwrap().central,
        changed.root(ROOT).unwrap().central
    );
}

#[test]
#[cfg(feature = "serde")]
fn snapshots_require_and_preserve_explicit_allocation_without_legacy_defaults() {
    use crate::persistence::snapshot::WorkspaceSnapshot;

    for allocation in [RootAllocation::Weighted, RootAllocation::PreferCentral] {
        let layout = weighted_layout(allocation, DockspaceAxis::Horizontal, true, true);
        let snapshot = WorkspaceSnapshot::capture(&layout.into_workspace()).unwrap();
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        let decoded: WorkspaceSnapshot = serde_json::from_slice(&bytes).unwrap();
        let restored = decoded.build_candidate(|_| true).unwrap();
        assert_eq!(restored.root(ROOT).unwrap().allocation, allocation);
        assert_eq!(WorkspaceSnapshot::capture(&restored).unwrap(), snapshot);
        let mut invalid = serde_json::to_value(snapshot).unwrap();
        invalid["roots"][0]
            .as_object_mut()
            .unwrap()
            .remove("allocation");
        assert!(serde_json::from_value::<WorkspaceSnapshot>(invalid).is_err());
    }
}

#[test]
fn complete_root_float_and_return_preserve_anchor_topology_and_allocation() {
    use crate::graph::command::{ContainedPosition, RootPresentationTarget, WorkspaceCommand};
    use crate::graph::transaction::WorkspaceTransaction;

    for allocation in [RootAllocation::Weighted, RootAllocation::PreferCentral] {
        let mut workspace =
            weighted_layout(allocation, DockspaceAxis::Horizontal, true, true).into_workspace();
        let original = *workspace.root(ROOT).unwrap();
        let items = workspace.item_multiset();
        let floating = FloatingPresentationId::new(1);
        for float in [true, false] {
            let source = workspace.capture_node_source(ROOT, original.node).unwrap();
            let command = if float {
                WorkspaceCommand::RehomeRoot {
                    source,
                    target: RootPresentationTarget::Contained {
                        surface: SURFACE,
                        floating,
                        rect: LogicalRect::new(10.0, 20.0, 500.0, 400.0).unwrap(),
                        position: ContainedPosition::Front,
                    },
                }
            } else {
                WorkspaceCommand::PromoteContained {
                    source,
                    surface: SURFACE,
                    floating,
                }
            };
            WorkspaceTransaction::from_commands([command])
                .apply(&mut workspace, &Default::default())
                .unwrap();
            assert_eq!(workspace.root(ROOT), Some(&original));
            assert_eq!(workspace.item_multiset(), items);
            workspace.validate().unwrap();
        }
        assert!(workspace.contained_floatings().next().is_none());
        assert_eq!(workspace.surface(SURFACE).unwrap().main_root, Some(ROOT));
    }
}
