use super::*;
use crate::geometry::{LogicalPoint, LogicalRect};
use crate::graph::{Node, Workspace};
use crate::ids::ItemId;
use crate::presentation::scene::{TabBarSceneId, TabSceneId};
use crate::presentation::tab_strip::{TabListMenuSessionId, TabStripStateKey};

fn tabs_node() -> crate::ids::NodeId {
    let mut builder = Workspace::builder();
    builder.insert_node(Node::tabs([]))
}

fn region(
    id: PresentationHitRegionId,
    layer: SceneLayerKey,
    precedence: PresentationHitPrecedence,
) -> PresentationHitRegion {
    PresentationHitRegion::new(
        id,
        HitRegion::new(LogicalRect::new(0.0, 0.0, 100.0, 100.0).expect("test rect is valid")),
        PresentationPointerLanes::HOVER_DROP,
        PresentationHitStackKey::new(PresentationPlane::Workspace, layer, precedence),
        PresentationHitBehavior::FallbackBlocker,
    )
}

#[test]
fn hover_drop_blocker_is_frontmost_except_for_the_complete_source_root() {
    let surface = SurfaceId::new(1);
    let source_root = RootId::new(10);
    let target_root = RootId::new(20);
    let floating = FloatingPresentationId::new(30);
    let target_tabs = tabs_node();
    let blocker = region(
        PresentationHitRegionId::new(
            surface,
            PresentationHitRegionKind::ContainedFrameBlocker(floating),
        ),
        SceneLayerKey::new(2),
        PresentationHitPrecedence::FallbackBlocker,
    );
    let lower_target = region(
        PresentationHitRegionId::new(
            surface,
            PresentationHitRegionKind::DropTarget(DropTargetId::Center {
                surface,
                root: target_root,
                tabs: target_tabs,
            }),
        ),
        SceneLayerKey::new(1),
        PresentationHitPrecedence::StandaloneCenter,
    );
    let point = LogicalPoint::new(50.0, 50.0).expect("test point is valid");
    let regions = [lower_target, blocker];

    assert_eq!(
        resolve_exclusive_regions(
            &regions,
            PresentationPointerLane::HoverDrop,
            point,
            DropSourceSuppression::default(),
        )
        .expect("the stack is unambiguous")
        .map(|region| region.id()),
        Some(blocker.id()),
    );
    assert_eq!(
        resolve_exclusive_regions(
            &regions,
            PresentationPointerLane::HoverDrop,
            point,
            DropSourceSuppression::complete_root(source_root, Some(floating)),
        )
        .expect("source suppression keeps one lower target")
        .map(|region| region.id()),
        Some(lower_target.id()),
    );
}

#[test]
fn complete_source_suppression_excludes_its_targets_and_guide_activation() {
    let surface = SurfaceId::new(1);
    let source_root = RootId::new(10);
    let floating = FloatingPresentationId::new(30);
    let source_tabs = tabs_node();
    let suppression = DropSourceSuppression::complete_root(source_root, Some(floating));

    assert!(suppression.excludes(PresentationHitRegionId::new(
        surface,
        PresentationHitRegionKind::DropTarget(DropTargetId::Center {
            surface,
            root: source_root,
            tabs: source_tabs,
        }),
    )));
    assert!(suppression.excludes(PresentationHitRegionId::new(
        surface,
        PresentationHitRegionKind::DropGuideActivation(DropGuideClusterId::outer(
            surface,
            source_root,
        )),
    )));
}

#[test]
fn disappearing_source_leaf_keeps_its_roots_outer_hover_receivers() {
    use crate::graph::command::{Edge, MovePayload};
    use crate::graph::{Axis, RootRecord, SurfacePresentation};

    let surface = SurfaceId::new(1);
    let root = RootId::new(10);
    let item = ItemId::new(1);
    let mut builder = Workspace::builder();
    let source_tabs = builder.insert_node(Node::tabs([item]));
    let remaining_tabs = builder.insert_node(Node::tabs([ItemId::new(2)]));
    let split = builder.insert_node(
        Node::equal_split(Axis::Horizontal, [source_tabs, remaining_tabs])
            .expect("source and remaining leaf form a valid split"),
    );
    builder.set_root(root, RootRecord::new(split));
    builder.set_surface(surface, SurfacePresentation::with_main(root));
    let workspace = builder.build().expect("self-docking workspace is valid");
    let payload = MovePayload::Item(
        workspace
            .capture_item_source(root, source_tabs, item)
            .expect("source tab is current"),
    );
    let suppression = DropSourceSuppression::from_source(&workspace, &payload, None);
    let outer = region(
        PresentationHitRegionId::new(
            surface,
            PresentationHitRegionKind::DropTarget(DropTargetId::OuterEdge {
                surface,
                root,
                node: split,
                edge: Edge::Right,
            }),
        ),
        SceneLayerKey::surface_base(),
        PresentationHitPrecedence::StandaloneOuterEdge,
    );
    let point = LogicalPoint::new(50.0, 50.0).expect("test point is valid");
    for kind in [
        PresentationHitRegionKind::DropTarget(DropTargetId::Center {
            surface,
            root,
            tabs: source_tabs,
        }),
        PresentationHitRegionKind::DropTarget(DropTargetId::InnerEdge {
            surface,
            root,
            node: source_tabs,
            edge: Edge::Right,
        }),
        PresentationHitRegionKind::DropTarget(DropTargetId::TabGap {
            surface,
            root,
            tabs: source_tabs,
            index: 0,
        }),
        PresentationHitRegionKind::DropGuideActivation(DropGuideClusterId::inner(
            surface,
            root,
            source_tabs,
        )),
    ] {
        let source = region(
            PresentationHitRegionId::new(surface, kind),
            SceneLayerKey::surface_base(),
            PresentationHitPrecedence::StandaloneCenter,
        );
        let regions = [outer, source];
        assert_eq!(
            resolve_exclusive_regions(
                &regions,
                PresentationPointerLane::HoverDrop,
                point,
                suppression,
            )
            .expect("removing source hits exposes the outer receiver")
            .map(|winner| winner.id()),
            Some(outer.id()),
            "removed source geometry must not mask a valid root receiver: {kind:?}",
        );
    }
    assert!(!suppression.excludes(PresentationHitRegionId::new(
        surface,
        PresentationHitRegionKind::DropGuideActivation(DropGuideClusterId::outer(surface, root)),
    )));
}

#[test]
fn popup_row_beats_its_blocker_and_popup_blocker_beats_workspace() {
    let surface = SurfaceId::new(1);
    let tabs = tabs_node();
    let bar = TabBarSceneId {
        root: RootId::new(10),
        tabs,
    };
    let session = TabListMenuSessionId::new_for_test(TabStripStateKey::new(surface, bar), 7);
    let point = LogicalPoint::new(50.0, 50.0).expect("test point is valid");
    let workspace = PresentationHitRegion::new(
        PresentationHitRegionId::new(
            surface,
            PresentationHitRegionKind::ContainedFrameBlocker(FloatingPresentationId::new(3)),
        ),
        HitRegion::new(LogicalRect::new(0.0, 0.0, 100.0, 100.0).expect("test rect is valid")),
        PresentationPointerLanes::CLICK,
        PresentationHitStackKey::new(
            PresentationPlane::Workspace,
            SceneLayerKey::new(100),
            PresentationHitPrecedence::FallbackBlocker,
        ),
        PresentationHitBehavior::FallbackBlocker,
    );
    let blocker = PresentationHitRegion::new(
        PresentationHitRegionId::new(
            surface,
            PresentationHitRegionKind::TabListMenuBlocker(session),
        ),
        HitRegion::new(LogicalRect::new(0.0, 0.0, 100.0, 100.0).expect("test rect is valid")),
        PresentationPointerLanes::ALL,
        PresentationHitStackKey::new(
            PresentationPlane::Popup(session),
            SceneLayerKey::surface_base(),
            PresentationHitPrecedence::FallbackBlocker,
        ),
        PresentationHitBehavior::FallbackBlocker,
    );
    let tab = TabSceneId {
        root: bar.root,
        tabs: bar.tabs,
        tab: (ItemId::new(20)).into(),
    };
    let row = PresentationHitRegion::new(
        PresentationHitRegionId::new(
            surface,
            PresentationHitRegionKind::TabListMenuRow { menu: session, tab },
        ),
        HitRegion::new(LogicalRect::new(0.0, 0.0, 100.0, 100.0).expect("test rect is valid")),
        PresentationPointerLanes::CLICK,
        PresentationHitStackKey::new(
            PresentationPlane::Popup(session),
            SceneLayerKey::surface_base(),
            PresentationHitPrecedence::PopupRow,
        ),
        PresentationHitBehavior::ExclusiveReceiver,
    );

    assert_eq!(workspace.stack().plane(), PresentationPlane::Workspace);
    assert_eq!(blocker.stack().plane(), PresentationPlane::Popup(session));
    assert_eq!(
        resolve_exclusive_regions(
            &[workspace, blocker],
            PresentationPointerLane::Click,
            point,
            DropSourceSuppression::default(),
        )
        .expect("different planes are never ambiguous")
        .map(|region| region.id()),
        Some(blocker.id()),
    );
    assert_eq!(
        resolve_exclusive_regions(
            &[workspace, blocker, row],
            PresentationPointerLane::Click,
            point,
            DropSourceSuppression::default(),
        )
        .expect("the popup row has unique precedence within its plane")
        .map(|region| region.id()),
        Some(row.id()),
    );
}
