use std::num::NonZeroUsize;

use dockspace::{
    geometry::{LogicalSize, PhysicalPoint, ScaleFactor},
    model::{
        DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, ItemId,
        RootId, SurfaceId,
    },
    policy::DockPolicy,
    runtime::native::{
        HostWindowToken, HostWorkAreaToken, NativeHostCapabilities, NativeHostCapability,
        NativeInputStorageLimit, NativePointerRoster, NativeReceiverAnswer, NativeSurfacePlacement,
        NativeWorkAreaFacts,
    },
};
use winit::dpi::PhysicalSize;

use super::*;

fn layout(ids: &[u64]) -> DockspaceLayout {
    DockspaceLayout::new(ids.iter().map(|&id| {
        DockspaceSurfaceLayout::new(
            SurfaceId::new(id),
            DockspaceRootLayout::new(RootId::new(id), DockspaceNode::tabs([ItemId::new(id)])),
        )
    }))
    .unwrap()
}

fn commit(session: &mut DockspaceSession) -> HostFrameReport {
    session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap()
        .commit()
        .unwrap()
}

fn window_id() -> WindowId {
    WindowId::from(41)
}

fn observe(
    _: NativeWindowBinding,
    _: &mut (),
    _: bool,
) -> Result<NativeWindowFacts, DockspaceRuntimeError> {
    Ok(NativeWindowFacts::live()
        .with_content_bounds(PhysicalRect::new(0.0, 0.0, 800.0, 600.0).unwrap())
        .with_native_scale_factor(ScaleFactor::new(1.0).unwrap())
        .with_presentation_scale_factor(ScaleFactor::new(1.0).unwrap()))
}

fn root_window(
    initial_outer_bounds: Option<PhysicalRect>,
) -> (DockspaceSession, NativeWindowHost<()>, NativeWindowBinding) {
    let mut session =
        DockspaceSession::from_layout(layout(&[1, 2]), DockPolicy::default()).unwrap();
    session
        .enable_managed_native_host_with_input_storage_limit(
            NativePointerRoster::Unknown,
            NativeInputStorageLimit::new(NonZeroUsize::MIN, 1 << 20),
        )
        .unwrap();
    session
        .configure_managed_native_capabilities(
            NativeHostCapabilities::none_supported()
                .with(NativeHostCapability::AuthoritativeInventory)
                .with(NativeHostCapability::WorkArea),
        )
        .unwrap();
    commit(&mut session);
    session
        .register_native_root(SurfaceId::new(1), HostWindowToken::new(1))
        .unwrap();
    let report = commit(&mut session);
    let binding = report.native_bindings()[0].window();
    let mut host = NativeWindowHost::new();
    host.insert(binding, window_id(), (), initial_outer_bounds)
        .unwrap();
    assert!(
        host.observe(&mut session, NativeWorkAreaRoster::Unknown, observe)
            .unwrap()
    );
    commit(&mut session);
    (session, host, binding)
}

fn retiring_shared_window() -> (
    DockspaceSession,
    NativeWindowHost<()>,
    Vec<NativeSurfaceBinding>,
) {
    let (mut session, mut host, binding) = root_window(None);
    let mut frame = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    let placements = [1_u32, 2].map(|id| {
        let x = f64::from(id - 1) * 400.0;
        NativeSurfacePlacement::new(
            SurfaceId::new(u64::from(id)),
            LogicalSize::new(400.0, 600.0).unwrap(),
            PhysicalPoint::new(x, 0.0).unwrap(),
            ScaleFactor::new(1.0).unwrap(),
            PhysicalRect::new(x, 0.0, 400.0, 600.0).unwrap(),
        )
    });
    frame
        .set_native_surface_placements(binding, &placements)
        .unwrap();
    let retired: Vec<_> = frame.native_surface_bindings_for_window(binding).collect();
    frame.commit().unwrap();
    assert_eq!(retired.len(), 2);
    let reset = session.prepare_layout_reset(layout(&[3])).unwrap();
    session
        .begin_native_layout_reset_frame(&reset, |_| NativeReceiverAnswer::Unknown)
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(host.retire_window(&session, binding, None), Some(()));
    (session, host, retired)
}

#[test]
fn destroyed_retirement_commits_and_retries_all_placements_without_a_new_snapshot() {
    let (mut session, mut host, retired) = retiring_shared_window();
    let binding = host.record_destroyed(window_id()).unwrap();
    host.mark_outputs_retired(binding);
    host.mark_callbacks_sealed(binding);
    assert!(
        host.observe(&mut session, NativeWorkAreaRoster::Unknown, observe)
            .unwrap()
    );
    let recorded = session.native_input_recorded_count();
    host.drain_retirements(&mut session).unwrap();
    assert_eq!(session.native_input_recorded_count(), recorded);
    assert!(
        retired
            .iter()
            .all(|&binding| session.recognizes_native_binding(binding))
    );
    commit(&mut session);

    // Only one quiescence record fits in ingress per commit.
    for remaining in [1, 0] {
        assert!(
            !host
                .observe(&mut session, NativeWorkAreaRoster::Unknown, observe)
                .unwrap()
        );
        host.drain_retirements(&mut session).unwrap();
        assert!(session.has_pending_native_input());
        assert_eq!(
            retired
                .iter()
                .filter(|&&binding| session.recognizes_native_binding(binding))
                .count(),
            remaining
        );
        commit(&mut session);
    }
    assert!(!host.has_retiring_windows());
    assert!(
        !host
            .observe(&mut session, NativeWorkAreaRoster::Unknown, observe)
            .unwrap()
    );
    assert!(!session.has_pending_native_input());
}

#[test]
fn retirement_withholds_snapshot_and_waits_for_host_owners() {
    let (mut session, mut host, retired) = retiring_shared_window();
    let window = retired[0].window();
    assert_eq!(
        host.insert(window, window_id(), (), None),
        Err((
            NativeWindowRegistryError::WindowAlreadyRegistered {
                window: window_id(),
            },
            (),
        ))
    );
    assert!(
        !host
            .observe(&mut session, NativeWorkAreaRoster::Unknown, observe)
            .unwrap()
    );
    assert!(!session.has_pending_native_input());
    assert_eq!(host.record_destroyed(window_id()), Some(window));
    assert_eq!(host.record_destroyed(window_id()), None);
    assert!(
        host.observe(&mut session, NativeWorkAreaRoster::Unknown, observe)
            .unwrap()
    );
    commit(&mut session);
    host.mark_outputs_retired(window);
    host.drain_retirements(&mut session).unwrap();
    assert!(!session.has_pending_native_input());
    assert!(host.has_retiring_windows());
    assert!(
        retired
            .iter()
            .all(|&binding| session.recognizes_native_binding(binding))
    );

    host.mark_callbacks_sealed(window);
    host.drain_retirements(&mut session).unwrap();
    assert!(session.has_pending_native_input());
}

#[test]
fn snapshot_deduplication_preserves_work_area_updates() {
    let (mut session, mut host, _) = root_window(None);
    let token = HostWorkAreaToken::new(1);
    let work_areas = NativeWorkAreaRoster::Exact(vec![NativeWorkAreaFacts::new(
        token,
        PhysicalRect::new(0.0, 0.0, 1000.0, 700.0).unwrap(),
        ScaleFactor::new(1.0).unwrap(),
    )]);
    assert!(
        host.observe(&mut session, work_areas.clone(), observe)
            .unwrap()
    );
    commit(&mut session);
    assert!(session.native_work_area(token).is_some());
    assert_eq!(
        host.observe(
            &mut session,
            NativeWorkAreaRoster::Exact(Vec::new()),
            observe
        )
        .unwrap_err()
        .native_kind(),
        Some(NativeHostErrorKind::InvalidFacts)
    );
    assert!(!host.observe(&mut session, work_areas, observe).unwrap());
    assert!(
        host.observe(&mut session, NativeWorkAreaRoster::Unknown, observe)
            .unwrap()
    );
    commit(&mut session);
    assert!(session.native_work_area(token).is_none());
}

fn requested_bounds() -> PhysicalRect {
    PhysicalRect::new(-100.0, 50.0, 420.0, 300.0).unwrap()
}

fn unavailable_geometry() -> WindowPlacementError {
    WindowPlacementError::GeometryUnavailable {
        client: PhysicalSize::new(0, 0),
        outer: PhysicalSize::new(160, 28),
    }
}

#[test]
fn transient_initial_placement_retries_back_off_until_the_next_due_attempt() {
    let bounds = requested_bounds();
    let id = window_id();
    let mut now = Instant::now();
    let (_, mut host, _) = root_window(Some(bounds));
    let changed = WindowPlacementError::GeometryChanged {
        before: PhysicalSize::new(420, 300),
        after: PhysicalSize::new(960, 640),
    };
    for (error, delay_ms) in [
        (changed, 32),
        (unavailable_geometry(), 64),
        (unavailable_geometry(), 128),
        (unavailable_geometry(), 250),
        (unavailable_geometry(), 250),
    ] {
        assert!(
            !host
                .retry_initial_placements_at(now, |window, _, requested| {
                    assert_eq!(window, id);
                    assert_eq!(requested, bounds);
                    Some(Err(error))
                })
                .unwrap()
        );
        let deadline = now + Duration::from_millis(delay_ms);
        assert_eq!(host.initial_placement_retry_deadline(), Some(deadline));
        assert!(
            !host
                .retry_initial_placements(deadline - Duration::from_millis(1), |_| {
                    panic!("an early wake must preserve the retry deadline")
                })
                .unwrap()
        );
        assert_eq!(host.initial_placement_retry_deadline(), Some(deadline));
        now = deadline;
    }
    // A later window event can still service a wake the application missed.
    now += Duration::from_secs(1);
    assert!(
        host.retry_initial_placements_at(now, |_, _, _| Some(Ok(())))
            .unwrap()
    );
    assert_eq!(host.initial_placement_retry_deadline(), None);
}

#[test]
fn permanent_initial_placement_error_clears_the_pending_request() {
    let (mut session, mut host, _) = root_window(Some(requested_bounds()));
    let id = window_id();
    let now = Instant::now();
    host.retry_initial_placements_at(now, |_, _, _| Some(Err(unavailable_geometry())))
        .unwrap();
    let deadline = host.initial_placement_retry_deadline().unwrap();
    let error = WindowPlacementError::DecorationsExceedBounds {
        requested: PhysicalSize::new(420, 300),
        client: PhysicalSize::new(420, 300),
        outer: PhysicalSize::new(900, 640),
    };
    assert_eq!(
        host.retry_initial_placements_at(deadline, |_, _, _| Some(Err(error))),
        Err(error)
    );
    assert_eq!(host.initial_placement_retry_deadline(), None);
    host.retry_initial_placement(id, |_| panic!("the request has been discarded"))
        .unwrap();
    host.observe(
        &mut session,
        NativeWorkAreaRoster::Unknown,
        |binding, resource, pending| {
            assert!(!pending);
            observe(binding, resource, pending)
        },
    )
    .unwrap();
}

#[test]
fn missing_resource_at_a_timed_retry_waits_for_an_event() {
    let (_, mut host, _) = root_window(Some(requested_bounds()));
    let id = window_id();
    host.retry_initial_placement_at(id, Instant::now(), |_, _| Some(Err(unavailable_geometry())))
        .unwrap();
    let deadline = host.initial_placement_retry_deadline().unwrap();
    let mut visited = false;
    assert!(
        !host
            .retry_initial_placements(deadline, |_| {
                visited = true;
                None
            })
            .unwrap()
    );
    assert!(visited);
    assert_eq!(host.initial_placement_retry_deadline(), None);
    assert!(
        host.retry_initial_placement_at(id, deadline, |_, _| Some(Ok(())))
            .unwrap()
    );
}

#[test]
fn retiring_window_cancels_its_pending_initial_placement_wake() {
    let (session, mut host, binding) = root_window(Some(requested_bounds()));
    let id = window_id();
    host.retry_initial_placement_at(id, Instant::now(), |_, _| Some(Err(unavailable_geometry())))
        .unwrap();
    let deadline = host.initial_placement_retry_deadline().unwrap();
    assert_eq!(host.retire_window(&session, binding, None), Some(()));
    assert_eq!(host.initial_placement_retry_deadline(), None);
    assert!(
        !host
            .retry_initial_placements(deadline, |_| panic!("the resource has been retired"))
            .unwrap()
    );
}

#[test]
fn permanent_error_discards_only_the_failing_window_in_a_multi_window_batch() {
    let (mut session, mut host, _) = root_window(Some(requested_bounds()));
    let first = window_id();
    session
        .register_native_root(SurfaceId::new(2), HostWindowToken::new(2))
        .unwrap();
    let report = commit(&mut session);
    let second_binding = report
        .native_bindings()
        .iter()
        .find(|binding| binding.surface() == SurfaceId::new(2))
        .unwrap()
        .window();
    let second = WindowId::from(99);
    host.insert(second_binding, second, (), Some(requested_bounds()))
        .unwrap();
    let error = WindowPlacementError::DecorationsExceedBounds {
        requested: PhysicalSize::new(420, 300),
        client: PhysicalSize::new(420, 300),
        outer: PhysicalSize::new(900, 640),
    };
    let now = Instant::now();
    assert_eq!(
        host.retry_initial_placements_at(now, |id, _, _| {
            if id == first {
                Some(Err(error))
            } else {
                panic!("later windows remain pending until the next call")
            }
        }),
        Err(error)
    );
    let mut visited = Vec::new();
    assert!(
        host.retry_initial_placements_at(now, |id, _, _| {
            visited.push(id);
            Some(Ok(()))
        })
        .unwrap()
    );
    assert_eq!(visited, vec![second]);
    assert_eq!(host.initial_placement_retry_deadline(), None);
}
