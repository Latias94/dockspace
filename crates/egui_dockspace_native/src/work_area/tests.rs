use super::*;
use dockspace::model::{DockspaceLayout, DockspaceNode, ItemId};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    native::{
        NativeHostCapabilities, NativeHostCapability, NativePointerRoster, NativeWindowBinding,
        NativeWindowFacts,
    },
    paint::SurfaceUnavailableReason,
};

fn area(top: f64) -> DisplayArea {
    DisplayArea {
        id: 12,
        display: PhysicalRect::new(-100.0, -100.0, 100.0, 100.0).unwrap(),
        work_area: PhysicalRect::new(-100.0, top, 100.0, -top).unwrap(),
        scale: ScaleFactor::new(1.5).unwrap(),
        frame_insets: None,
    }
}

fn publish(session: &mut DockspaceSession, roster: NativeWorkAreaRoster) {
    session
        .report_managed_native_snapshot(
            std::iter::empty::<(NativeWindowBinding, NativeWindowFacts)>(),
            roster,
        )
        .unwrap();
    let mut frame = session.begin_host_frame().unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
}

#[test]
fn work_area_routes_wait_for_the_current_complete_roster_commit() {
    let layout = DockspaceLayout::single(DockspaceNode::central_tabs([ItemId::new(1)])).unwrap();
    let mut session = DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
    session
        .enable_managed_native_host(NativePointerRoster::Unknown)
        .unwrap();
    session
        .configure_managed_native_capabilities(
            NativeHostCapabilities::none_supported()
                .with(NativeHostCapability::AuthoritativeInventory)
                .with(NativeHostCapability::WorkArea),
        )
        .unwrap();

    let mut areas = NativeWorkAreas::default();
    let point = PhysicalPoint::new(-90.0, -95.0).unwrap();
    let old = areas.update(Some(vec![area(-80.0)]));
    assert_eq!(areas.binding_at(&session, point), None);
    publish(&mut session, old.clone());
    let before = areas.binding_at(&session, point).unwrap();
    assert_eq!(areas.update(Some(vec![area(-80.0)])), old);
    assert_eq!(areas.binding_at(&session, point), Some(before));

    let changed = areas.update(Some(vec![area(-70.0)]));
    assert_eq!(areas.binding_at(&session, point), None);
    publish(&mut session, changed);
    assert_ne!(areas.binding_at(&session, point).unwrap(), before);
    assert_eq!(
        areas.binding_at(&session, PhysicalPoint::new(0.0, -95.0).unwrap()),
        None
    );

    assert_eq!(areas.update(None), NativeWorkAreaRoster::Unknown);
    assert_eq!(areas.binding_at(&session, point), None);
}
