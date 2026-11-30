use super::*;
use crate::pointer_event::{NativePointerTranslation, NativePointerTranslator};
use dockspace::model::{
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, ItemId, RootId,
    SurfaceId,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    native::{
        HostWindowToken, NativeDesktopPointerLocation, NativeDesktopPosition, NativePointerEvent,
        NativePointerLocation, NativePointerRoster, NativeReceiverAnswer, NativeSurfaceBinding,
        NativeWindowFacts, NativeWindowInputState, NativeWindowPresentationState,
        NativeWorkAreaRoster,
    },
    paint::SurfaceUnavailableReason,
    pointer::PointerButton,
};
use winit::dpi::{PhysicalPosition, PhysicalSize as WinitSize};
use winit::event::{DeviceId, PointerEventGeometry, Touch, TouchPhase};

const WINDOW: u64 = 70;

fn geometry(scale: f64) -> NativeLocalGeometry {
    NativeLocalGeometry::new(
        PhysicalSize::new(800.0, 600.0).unwrap(),
        ScaleFactor::new(scale).unwrap(),
    )
}

fn commit_geometry(
    session: &mut DockspaceSession,
    binding: NativeSurfaceBinding,
    geometry: NativeLocalGeometry,
) {
    session
        .report_managed_native_snapshot(
            [(
                binding,
                NativeWindowFacts::live()
                    .with_content_size(geometry.content_size())
                    .with_native_scale_factor(geometry.native_scale_factor())
                    .with_presentation_scale_factor(geometry.native_scale_factor())
                    .with_input(NativeWindowInputState::ReceivesInput, None)
                    .with_presentation(NativeWindowPresentationState::Visible),
            )],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
    let mut frame = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
}

fn local_fixture() -> (
    DockspaceSession,
    NativeSurfaceBinding,
    NativeWindows<WindowId, ()>,
) {
    let surface = SurfaceId::new(1);
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        surface,
        DockspaceRootLayout::new(
            RootId::new(1),
            DockspaceNode::central_tabs([ItemId::new(1)]),
        ),
    )])
    .unwrap();
    let mut session = DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
    session
        .enable_managed_native_host(NativePointerRoster::Exact(Vec::new()))
        .unwrap();
    session
        .configure_managed_native_capabilities(
            dockspace::runtime::native::NativeHostCapabilities::none_supported()
                .with(dockspace::runtime::native::NativeHostCapability::AuthoritativeInventory),
        )
        .unwrap();
    session
        .register_native_root(surface, HostWindowToken::new(WINDOW))
        .unwrap();
    let mut frame = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    let binding = frame.commit().unwrap().native_bindings()[0];
    commit_geometry(&mut session, binding, geometry(1.0));
    let mut measure = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    measure
        .measure_surface(
            surface,
            dockspace::runtime::paint::UniformSurfaceMetrics::new(
                dockspace::geometry::LogicalRect::new(0.0, 0.0, 800.0, 600.0).unwrap(),
                dockspace::geometry::LogicalSize::new(32.0, 24.0).unwrap(),
                80.0,
            )
            .unwrap(),
        )
        .unwrap();
    measure
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    measure.commit().unwrap();
    let mut paint = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    let receipt = paint
        .paint_plan(surface)
        .unwrap()
        .unwrap()
        .execute_surface_program(|_| Ok::<(), ()>(()))
        .unwrap();
    paint.confirm_surface_painted(receipt).unwrap();
    let mut report = paint.commit().unwrap();
    let [output] = report.take_painted_outputs().try_into().unwrap();
    session
        .report_surface_presentation(
            output,
            dockspace::runtime::paint::SurfacePresentationResult::Presented,
        )
        .unwrap();
    let mut presented = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    presented
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    presented.commit().unwrap();

    let mut windows = NativeWindows::new();
    windows.insert(binding, WindowId::from(WINDOW), ()).unwrap();
    assert!(session.native_local_coordinates(binding).is_some());
    (session, binding, windows)
}

fn facts(scale: f64) -> PointerEventFacts {
    PointerEventFacts {
        surface_position: Some(PhysicalPosition::new(30.0, 40.0)),
        geometry: Some(PointerEventGeometry {
            surface_size: WinitSize::new(800, 600),
            scale_factor: scale,
        }),
        ..Default::default()
    }
}

fn motion(facts: PointerEventFacts) -> WindowEvent {
    WindowEvent::CursorMoved {
        device_id: DeviceId::dummy(),
        position: PhysicalPosition::new(30.0, 40.0),
        facts,
    }
}

fn capture<'a>(
    event: &'a WindowEvent,
    session: &DockspaceSession,
    binding: NativeSurfaceBinding,
    windows: &NativeWindows<WindowId, ()>,
    geometry: NativeLocalGeometry,
) -> NativeWindowEventRecord<'a> {
    NativeWindowEventRecord::new(event, session, binding.window(), Some(geometry), |id| {
        live_window_binding(windows, session, id)
    })
}

#[test]
fn wayland_motion_requires_current_frozen_geometry() {
    let (session, binding, windows) = local_fixture();
    let exact = motion(facts(1.0));
    let old_scale = motion(facts(2.0));
    let geometry_missing = motion(PointerEventFacts {
        geometry: None,
        ..facts(1.0)
    });
    assert!(matches!(
        capture(&exact, &session, binding, &windows, geometry(1.0)).pointer_location(),
        CapturedNativePointerLocation::NativeLocal(NativeLocalPointerLocation::Exact(_))
    ));
    for (event, callback) in [(&old_scale, geometry(1.0)), (&exact, geometry(2.0))] {
        assert_eq!(
            capture(event, &session, binding, &windows, callback).pointer_location(),
            CapturedNativePointerLocation::NativeLocal(NativeLocalPointerLocation::Unknown)
        );
    }
    assert_eq!(
        capture(
            &geometry_missing,
            &session,
            binding,
            &windows,
            geometry(1.0)
        )
        .pointer_location(),
        CapturedNativePointerLocation::Desktop
    );
}

#[test]
fn desktop_motion_retains_both_lanes_only_when_foreign_does_not_block() {
    let (session, binding, windows) = local_fixture();
    let point = PhysicalPoint::new(130.0, 240.0).unwrap();
    let mut observed = facts(1.0);
    observed.desktop_position = Some(PhysicalPosition::new(point.x(), point.y()));
    observed.hover = PointerWindowRoute::Window(WindowId::from(WINDOW));
    let event = motion(observed);
    let record = capture(&event, &session, binding, &windows, geometry(1.0));
    assert!(matches!(
        record.pointer_location(),
        CapturedNativePointerLocation::LocalToDesktop(_)
    ));
    assert_eq!(
        record.pointer_routes().hover(),
        NativePointerRouteSnapshot::Dock(binding.window())
    );

    observed.hover = PointerWindowRoute::Foreign;
    let event = motion(observed);
    let record = capture(&event, &session, binding, &windows, geometry(1.0));
    let NativePointerTranslation::Input(input) = NativePointerTranslator::default()
        .translate(&record, |_| panic!("foreign hover has no work-area route"))
    else {
        panic!("motion must reach the pointer journal");
    };
    assert_eq!(
        input.location(),
        NativePointerLocation::Desktop(NativeDesktopPointerLocation::new(
            NativeDesktopPosition::Exact(point),
            NativePointerHover::Foreign,
            None,
        ))
    );
}

#[test]
fn unknown_window_routes_keep_the_exact_callback_delivery() {
    let (session, binding, mut windows) = local_fixture();
    let same = PointerWindowRoute::Window(WindowId::from(WINDOW));
    let event = motion(PointerEventFacts {
        hover: same,
        capture: same,
        ..Default::default()
    });
    windows.remove(binding).unwrap();
    let routes = capture(&event, &session, binding, &windows, geometry(1.0)).pointer_routes();
    assert_eq!(
        routes.delivery(),
        NativePointerRouteSnapshot::Dock(binding.window())
    );
    assert_eq!(routes.hover(), NativePointerRouteSnapshot::Unknown);
    assert_eq!(routes.capture(), NativePointerRouteSnapshot::Unknown);
    assert!(live_window_binding(&windows, &session, WindowId::from(WINDOW)).is_none());
}

#[test]
fn touch_terminal_does_not_use_new_geometry_and_still_ends_the_contact() {
    let (mut session, binding, windows) = local_fixture();
    let touch = |phase, observed| {
        WindowEvent::Touch(Touch {
            device_id: DeviceId::dummy(),
            phase,
            location: PhysicalPosition::new(30.0, 40.0),
            force: None,
            id: 9,
            facts: observed,
        })
    };
    let mut observed = facts(1.0);
    observed.desktop_position = Some(PhysicalPosition::new(130.0, 240.0));
    let start = touch(TouchPhase::Started, observed);
    let mut translator = NativePointerTranslator::default();
    let first = capture(&start, &session, binding, &windows, geometry(1.0));
    let NativePointerTranslation::Input(pressed) = translator.translate(&first, |_| None) else {
        panic!("touch start must enroll the contact");
    };
    assert!(matches!(
        pressed.location(),
        NativePointerLocation::NativeLocal(NativeLocalPointerLocation::Exact(_))
    ));

    commit_geometry(&mut session, binding, geometry(2.0));
    let end = touch(TouchPhase::Ended, observed);
    let record = capture(&end, &session, binding, &windows, geometry(2.0));
    let NativePointerTranslation::Input(ended) = translator.translate(&record, |_| None) else {
        panic!("stale terminal coordinates must still end the contact");
    };
    assert_eq!(ended.pointer(), pressed.pointer());
    assert_eq!(
        ended.event(),
        NativePointerEvent::ContactEnded(PointerButton::Primary)
    );
    assert_eq!(
        ended.location(),
        NativePointerLocation::NativeLocal(NativeLocalPointerLocation::Unknown)
    );
    assert_eq!(
        translator.translate(&record, |_| None),
        NativePointerTranslation::Ignored
    );
}
