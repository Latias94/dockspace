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

fn root_window() -> (DockspaceSession, NativeWindowHost<()>, NativeWindowBinding) {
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
    host.insert(binding, window_id(), (), None).unwrap();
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
    let (mut session, mut host, binding) = root_window();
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
    let (mut session, mut host, _) = root_window();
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
