//! Cardinal-edge batches reuse the same constraints as separate semantic actions.

use dockspace::geometry::{LogicalRect, LogicalSize};
use dockspace::model::{
    DockspaceContainedLayout, DockspaceLayout, DockspaceNode, DockspaceRootLayout,
    DockspaceSurfaceLayout, FloatingPresentationId, ItemId, RootId, SurfaceId,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    DockspaceSession,
    paint::{
        ContainedResizeDirection, SurfaceContainedResizeAdjustment, SurfacePaintPlan,
        SurfaceUnavailableReason, UniformSurfaceMetrics,
    },
};

const SURFACE: SurfaceId = SurfaceId::new(1);
const ROOT: RootId = RootId::new(1);
const FLOATING_ROOT: RootId = RootId::new(2);
const FLOATING: FloatingPresentationId = FloatingPresentationId::new(1);
const FIRST: ItemId = ItemId::new(1);
const SECOND: ItemId = ItemId::new(2);
const THIRD: ItemId = ItemId::new(3);

fn contained_session(policy: DockPolicy) -> DockspaceSession {
    let contained_rect =
        LogicalRect::new(160.0, 120.0, 320.0, 240.0).expect("contained rectangle validates");
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(ROOT, DockspaceNode::central_tabs([FIRST, THIRD])),
    )
    .with_contained(DockspaceContainedLayout::new(
        FLOATING,
        DockspaceRootLayout::new(FLOATING_ROOT, DockspaceNode::tabs([SECOND])),
        contained_rect,
    ))])
    .expect("contained surface-action layout validates");
    DockspaceSession::from_layout(layout, policy)
        .expect("contained surface-action session initializes")
}

fn contained_rect(session: &DockspaceSession) -> LogicalRect {
    session
        .view()
        .contained(FLOATING)
        .expect("the test contained presentation remains open")
        .rect()
}

fn metrics() -> UniformSurfaceMetrics {
    UniformSurfaceMetrics::new(
        LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("test bounds validate"),
        LogicalSize::new(64.0, 48.0).expect("test minimum validates"),
        96.0,
    )
    .expect("test metrics validate")
}

fn install_ready_candidate(session: &mut DockspaceSession) {
    let mut frame = session
        .begin_host_frame()
        .expect("measurement frame begins");
    frame
        .measure_surface(SURFACE, metrics())
        .expect("surface measurement succeeds");
    frame.commit().expect("ready candidate commits");
}

fn inspect_surface<R>(
    session: &mut DockspaceSession,
    inspect: impl FnOnce(SurfacePaintPlan<'_>) -> R,
) -> R {
    let mut frame = session.begin_host_frame().expect("inspection frame begins");
    let result = inspect(
        frame
            .paint_plan(SURFACE)
            .expect("inspection plan lookup succeeds")
            .expect("the current candidate is paintable"),
    );
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .expect("inspection retains the surface roster");
    frame.commit().expect("inspection finishes before input");
    result
}

fn apply(
    session: &mut DockspaceSession,
    direction: ContainedResizeDirection,
    steps: &[SurfaceContainedResizeAdjustment],
    deferred: bool,
) {
    let metrics = inspect_surface(session, |plan| {
        UniformSurfaceMetrics::new(plan.bounds(), LogicalSize::new(64.0, 48.0).unwrap(), 96.0)
            .unwrap()
    });
    let mut frame = session.begin_host_frame().unwrap();
    let action = frame
        .paint_plan(SURFACE)
        .unwrap()
        .unwrap()
        .prepare_contained_resize_adjustment_sequence(FLOATING, direction, steps.iter().copied())
        .expect("the exact cardinal edge prepares one sequence action");
    if deferred {
        frame
            .submit_deferred_surface_action(action.into_deferred())
            .unwrap();
    } else {
        frame.submit_surface_action(action).unwrap();
    }
    frame.measure_surface(SURFACE, metrics).unwrap();
    frame.commit().unwrap();
}

#[test]
fn contained_resize_sequence_preserves_repetition_round_trips_and_endpoint_order() {
    use SurfaceContainedResizeAdjustment::{Decrement, Increment};
    let sequences = [
        vec![Increment, Increment],
        vec![Increment, Decrement],
        std::iter::repeat_n(Increment, 64)
            .chain([Decrement])
            .collect(),
        std::iter::repeat_n(Decrement, 64)
            .chain([Increment])
            .collect(),
    ];
    for direction in [
        ContainedResizeDirection::North,
        ContainedResizeDirection::East,
        ContainedResizeDirection::South,
        ContainedResizeDirection::West,
    ] {
        for deferred in [false, true] {
            for sequence in &sequences {
                let mut separate = contained_session(DockPolicy::default());
                install_ready_candidate(&mut separate);
                for step in sequence {
                    apply(&mut separate, direction, &[*step], deferred);
                }
                let expected = contained_rect(&separate);
                let mut batched = contained_session(DockPolicy::default());
                install_ready_candidate(&mut batched);
                apply(&mut batched, direction, sequence, deferred);
                assert_eq!(
                    contained_rect(&batched),
                    expected,
                    "{direction:?}, deferred={deferred}, sequence={sequence:?}"
                );
            }
        }
    }
}

#[test]
fn contained_resize_sequence_keeps_the_opposite_edge_of_an_offscreen_source() {
    let fixture = || {
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(ROOT, DockspaceNode::central_tabs([FIRST])),
        )
        .with_contained(DockspaceContainedLayout::new(
            FLOATING,
            DockspaceRootLayout::new(FLOATING_ROOT, DockspaceNode::tabs([SECOND])),
            LogicalRect::new(160.0, 500.0, 320.0, 200.0).unwrap(),
        ))])
        .unwrap();
        let mut session = DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
        install_ready_candidate(&mut session);
        session
    };
    let steps = [SurfaceContainedResizeAdjustment::Increment; 2];
    for deferred in [false, true] {
        let mut separate = fixture();
        for step in steps {
            apply(
                &mut separate,
                ContainedResizeDirection::North,
                &[step],
                deferred,
            );
        }
        let expected = contained_rect(&separate);
        assert_eq!(
            expected,
            LogicalRect::new(160.0, 532.0, 320.0, 168.0).unwrap()
        );
        let mut batched = fixture();
        apply(
            &mut batched,
            ContainedResizeDirection::North,
            &steps,
            deferred,
        );
        assert_eq!(contained_rect(&batched), expected);
    }
}

#[test]
fn contained_resize_at_the_right_edge_preserves_an_oversized_height() {
    use SurfaceContainedResizeAdjustment::{Decrement, Increment};
    let bounds = LogicalRect::new(0.0, 0.0, 600.0, 400.0).unwrap();
    let source = LogicalRect::new(200.0, 0.0, 400.0, 500.0).unwrap();
    for deferred in [false, true] {
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(ROOT, DockspaceNode::central_tabs([FIRST])),
        )
        .with_contained(DockspaceContainedLayout::new(
            FLOATING,
            DockspaceRootLayout::new(FLOATING_ROOT, DockspaceNode::tabs([SECOND])),
            source,
        ))])
        .unwrap();
        let mut session = DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
        let mut frame = session.begin_host_frame().unwrap();
        let metrics =
            UniformSurfaceMetrics::new(bounds, LogicalSize::new(64.0, 48.0).unwrap(), 96.0)
                .unwrap();
        frame.measure_surface(SURFACE, metrics).unwrap();
        frame.commit().unwrap();

        apply(
            &mut session,
            ContainedResizeDirection::East,
            &[Increment],
            deferred,
        );
        assert_eq!(contained_rect(&session), source);
        apply(
            &mut session,
            ContainedResizeDirection::East,
            &[Increment, Decrement],
            deferred,
        );
        assert_eq!(
            contained_rect(&session),
            LogicalRect::new(200.0, 0.0, 384.0, 500.0).unwrap()
        );
    }
}

#[test]
fn contained_resize_sequence_rejects_empty_diagonal_and_policy_denied_actions() {
    for enabled in [false, true] {
        let mut policy = DockPolicy::default();
        policy.set_allow_contained_transform(enabled);
        let mut session = contained_session(policy);
        install_ready_candidate(&mut session);
        inspect_surface(&mut session, |plan| {
            assert!(
                plan.prepare_contained_resize_adjustment_sequence(
                    FLOATING,
                    ContainedResizeDirection::East,
                    [],
                )
                .is_none()
            );
            assert!(
                plan.prepare_contained_resize_adjustment_sequence(
                    FLOATING,
                    ContainedResizeDirection::NorthEast,
                    [SurfaceContainedResizeAdjustment::Increment; 2],
                )
                .is_none()
            );
            assert_eq!(
                plan.prepare_contained_resize_adjustment_sequence(
                    FLOATING,
                    ContainedResizeDirection::East,
                    [SurfaceContainedResizeAdjustment::Increment; 2],
                )
                .is_some(),
                enabled
            );
        });
    }
}
