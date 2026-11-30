//! Empty anchors and numeric allocation are independent product contracts.

use dockspace::geometry::{LogicalRect, LogicalSize};
use dockspace::model::{
    DockAnchor, DockPlacement, DockspaceAxis, DockspaceContainedLayout, DockspaceLayout,
    DockspaceLayoutError, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout,
    FloatingPresentationId, ItemId, RootAllocation, RootId, SurfaceId, TabKey,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    DockspaceRuntimeError, DockspaceSession,
    paint::{
        SurfaceMeasurementAnswer, SurfaceMeasurementRequest, SurfacePaintProgramOperation,
        SurfacePaintProgramStep, SurfaceUnavailableReason, TabStripMetrics,
    },
};

const SURFACE: SurfaceId = SurfaceId::new(1);
const ROOT: RootId = RootId::new(1);
const FLOATING_ROOT: RootId = RootId::new(2);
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

fn measured_tabs(
    session: &mut DockspaceSession,
    axis: DockspaceAxis,
    constrained: bool,
) -> Vec<LogicalRect> {
    let config = session.presentation_config();
    let full_extent = 800.0 + 2.0 * config.splitter_thickness();
    let bounds = match axis {
        DockspaceAxis::Horizontal => LogicalRect::new(0.0, 0.0, full_extent, 600.0),
        DockspaceAxis::Vertical => LogicalRect::new(0.0, 0.0, 600.0, full_extent),
    }
    .unwrap();
    let tab_height = config.tab_bar_height();
    let mut frame = session.begin_host_frame().unwrap();
    let plan = frame
        .prepare_surface_with(SURFACE, |request| {
            Ok::<_, DockspaceRuntimeError>(match request {
                SurfaceMeasurementRequest::DockBounds { .. }
                | SurfaceMeasurementRequest::PopupPlaneBounds { .. } => {
                    SurfaceMeasurementAnswer::Bounds(bounds)
                }
                SurfaceMeasurementRequest::PaneSizing { item, .. } => {
                    let minimum = if constrained && item == Some(FIRST) {
                        match axis {
                            DockspaceAxis::Horizontal => LogicalSize::new(300.0, 0.0),
                            DockspaceAxis::Vertical => LogicalSize::new(0.0, 300.0 - tab_height),
                        }
                    } else {
                        LogicalSize::new(0.0, 0.0)
                    }
                    .unwrap();
                    SurfaceMeasurementAnswer::PaneSizing((minimum).into())
                }
                SurfaceMeasurementRequest::TabIntrinsic { .. } => {
                    SurfaceMeasurementAnswer::TabIntrinsic(60.0)
                }
                SurfaceMeasurementRequest::TabStrip { .. } => {
                    SurfaceMeasurementAnswer::TabStrip(TabStripMetrics::new(0.0, 0.0).unwrap())
                }
            })
        })
        .unwrap()
        .ready()
        .expect("valid measured panes must compile");
    let mut tabs = Vec::new();
    plan.visit_surface_program(|step| {
        if let SurfacePaintProgramStep::Operation {
            operation: SurfacePaintProgramOperation::Tabs(record),
            ..
        } = step
        {
            tabs.push(record.bounds());
        }
        Ok::<_, std::convert::Infallible>(())
    })
    .unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
    tabs
}

#[test]
fn measured_weighted_and_preferred_anchors_have_explicit_independent_sizes() {
    for axis in [DockspaceAxis::Horizontal, DockspaceAxis::Vertical] {
        for allocation in [RootAllocation::Weighted, RootAllocation::PreferCentral] {
            for empty in [false, true] {
                for nested in [false, true] {
                    let layout = weighted_layout(allocation, axis, empty, nested);
                    let mut session =
                        DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
                    for constrained in [false, true] {
                        let tabs = measured_tabs(&mut session, axis, constrained);
                        assert_eq!(tabs.len(), 3 + usize::from(nested));
                        let expected = match (constrained, allocation) {
                            (false, _) => [200.0, 400.0, 200.0],
                            (true, RootAllocation::Weighted) => [300.0, 1000.0 / 3.0, 500.0 / 3.0],
                            (true, RootAllocation::PreferCentral) => [300.0, 300.0, 200.0],
                        };
                        for (index, size) in [0, 1, tabs.len() - 1].into_iter().zip(expected) {
                            let rect = tabs[index];
                            let actual = match axis {
                                DockspaceAxis::Horizontal => rect.width(),
                                DockspaceAxis::Vertical => rect.height(),
                            };
                            assert!(
                                (actual - size).abs() < 1.0e-6,
                                "{axis:?}, {allocation:?}, empty={empty}, nested={nested}: {actual} != {size}"
                            );
                        }
                        assert_eq!(session.view().root(ROOT).unwrap().allocation(), allocation);
                        assert_eq!(
                            session
                                .view()
                                .root(ROOT)
                                .unwrap()
                                .central()
                                .unwrap()
                                .tabs()
                                .unwrap()
                                .items()
                                .next()
                                .is_none(),
                            empty
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn allocation_defaults_to_weighted_and_central_preference_requires_an_anchor() {
    let root = || DockspaceRootLayout::new(ROOT, DockspaceNode::tabs([FIRST]));
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(SURFACE, root())]).unwrap();
    assert_eq!(
        layout.view().root(ROOT).unwrap().allocation(),
        RootAllocation::Weighted
    );
    assert!(matches!(
        DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            root().allocation(RootAllocation::PreferCentral)
        )]),
        Err(DockspaceLayoutError::CentralAllocationWithoutAnchor { root: ROOT })
    ));
}

#[test]
fn moving_last_content_preserves_main_anchor_and_retires_contained_source_for_both_allocations() {
    for allocation in [RootAllocation::Weighted, RootAllocation::PreferCentral] {
        let main = DockspaceRootLayout::new(
            ROOT,
            DockspaceNode::equal_split(
                DockspaceAxis::Horizontal,
                [
                    DockspaceNode::central_tabs([FIRST]),
                    DockspaceNode::tabs([MIDDLE]),
                ],
            )
            .unwrap(),
        )
        .allocation(allocation);
        let floating = DockspaceContainedLayout::new(
            FloatingPresentationId::new(1),
            DockspaceRootLayout::new(FLOATING_ROOT, DockspaceNode::central_tabs([LAST]))
                .allocation(allocation),
            LogicalRect::new(10.0, 20.0, 320.0, 240.0).unwrap(),
        );
        let layout = DockspaceLayout::new([
            DockspaceSurfaceLayout::new(SURFACE, main).with_contained(floating)
        ])
        .unwrap();
        let mut session = DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
        for item in [FIRST, LAST] {
            let mut frame = session.begin_host_frame().unwrap();
            frame
                .dock_item_current(item, DockPlacement::Center(DockAnchor::Item(MIDDLE)))
                .unwrap();
            frame
                .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
                .unwrap();
            frame.commit().unwrap();
        }
        let view = session.view();
        let root = view.root(ROOT).unwrap();
        assert_eq!(root.allocation(), allocation);
        assert!(
            root.central()
                .unwrap()
                .tabs()
                .unwrap()
                .items()
                .next()
                .is_none()
        );
        assert!(root.retains_empty_central_root());
        assert!(view.root(FLOATING_ROOT).is_none());
        assert_eq!(
            view.item(MIDDLE)
                .unwrap()
                .tabs()
                .expect("fixture item belongs to a tabs container")
                .items()
                .collect::<Vec<_>>(),
            &[MIDDLE, FIRST, LAST]
        );
        assert_eq!(
            view.item(MIDDLE)
                .unwrap()
                .tabs()
                .expect("fixture item belongs to a tabs container")
                .selected(),
            Some(TabKey::for_item(LAST))
        );
        let restored = view.to_layout();
        assert_eq!(restored.view().root(ROOT).unwrap().allocation(), allocation);
    }
}
