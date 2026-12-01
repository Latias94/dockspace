use dockspace::{
    geometry::{LogicalRect, LogicalSize, PhysicalRect, ScaleFactor},
    model::{DockspaceLayout, DockspaceNode, ItemId, SurfaceId},
    policy::DockPolicy,
    runtime::{
        DockspaceHostFrame, HostFrameReport,
        native::{
            HostWindowToken, NativeDragPreviewKind, NativeEffectOperation, NativeHostCapabilities,
            NativeHostCapability, NativePointerRoster, NativeReceiverAnswer, NativeReceiverPurpose,
            NativeReceiverQuery, NativeWindowFacts, NativeWindowHit, NativeWindowInputState,
            NativeWindowPresentationState,
        },
        paint::{
            DockspaceReceiverDescriptor, SurfacePresentationArtifact, SurfacePresentationResult,
            SurfaceUnavailableReason, UniformSurfaceMetrics,
        },
    },
};
use winit::{
    dpi::PhysicalPosition,
    event::{PointerEventFacts, PointerWindowRoute},
};

use super::*;

const SURFACE: SurfaceId = SurfaceId::new(1);
const TAB: ItemId = ItemId::new(2);
const WINDOW: u64 = 11;

#[derive(Clone, Copy)]
struct Scene {
    artifact: SurfacePresentationArtifact,
    tab: DockspaceReceiverDescriptor,
}

struct Fixture {
    session: DockspaceSession,
    windows: NativeWindows<WindowId, ()>,
    work_areas: NativeWorkAreas,
    pointer: NativePointerState,
    provisional: Option<(PointerId, NativeDragTearOff)>,
    scene: Option<Scene>,
    time: Duration,
}

impl Fixture {
    fn new() -> Self {
        let layout =
            DockspaceLayout::single(DockspaceNode::central_tabs([ItemId::new(1), TAB])).unwrap();
        let mut policy = DockPolicy::default();
        policy.set_allow_native_surfaces(true);
        let mut session = DockspaceSession::from_layout(layout, policy).unwrap();
        session
            .enable_managed_native_host(NativePointerRoster::Exact(Vec::new()))
            .unwrap();
        let capabilities = [
            NativeHostCapability::AuthoritativeInventory,
            NativeHostCapability::AuthoritativeButtonState,
            NativeHostCapability::PointerHitTestObservation,
            NativeHostCapability::PointerHitTestControl,
            NativeHostCapability::DesktopPointerPosition,
            NativeHostCapability::HoveredWindow,
            NativeHostCapability::NativeWindowLifecycle,
            NativeHostCapability::GlobalWindowPlacement,
            NativeHostCapability::WorkArea,
        ]
        .into_iter()
        .fold(NativeHostCapabilities::none_supported(), |caps, cap| {
            caps.with(cap)
        });
        session
            .configure_managed_native_capabilities(capabilities)
            .unwrap();
        session
            .register_native_root(SURFACE, HostWindowToken::new(1))
            .unwrap();
        let mut windows = NativeWindows::new();
        let root = commit(session.begin_native_host_frame(|_| unreachable!()).unwrap())
            .native_bindings()[0];
        windows
            .insert(root.window(), WindowId::from(WINDOW), ())
            .unwrap();
        let bounds = PhysicalRect::new(100.0, 80.0, 640.0, 480.0).unwrap();
        let scale = ScaleFactor::new(1.0).unwrap();
        let facts = NativeWindowFacts::live()
            .with_outer_bounds(bounds)
            .with_content_bounds(bounds)
            .with_native_scale_factor(scale)
            .with_presentation_scale_factor(scale)
            .with_input(NativeWindowInputState::ReceivesInput, None)
            .with_presentation(NativeWindowPresentationState::Visible);
        let (work_areas, roster) =
            NativeWorkAreas::test_display(PhysicalRect::new(0.0, 0.0, 1400.0, 1000.0).unwrap());
        session
            .report_managed_native_snapshot([(root, facts)], roster)
            .unwrap();
        let mut fixture = Self {
            session,
            windows,
            work_areas,
            pointer: NativePointerState::default(),
            provisional: None,
            scene: None,
            time: Duration::ZERO,
        };
        fixture.paint();
        fixture
    }

    fn paint(&mut self) -> HostFrameReport {
        let mut frame = self
            .session
            .begin_native_host_frame(|_| unreachable!())
            .unwrap();
        frame
            .measure_surface(
                SURFACE,
                UniformSurfaceMetrics::new(
                    LogicalRect::new(0.0, 0.0, 640.0, 480.0).unwrap(),
                    LogicalSize::new(32.0, 24.0).unwrap(),
                    80.0,
                )
                .unwrap(),
            )
            .unwrap();
        let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
        let tab = plan.tab_receiver(TAB).unwrap();
        let receipt = plan.execute_surface_program(|_| Ok::<_, ()>(())).unwrap();
        frame.confirm_surface_painted(receipt).unwrap();
        let output = commit(frame).take_painted_outputs().pop().unwrap();
        self.scene = Some(Scene {
            artifact: output.presentation_artifact(),
            tab,
        });
        self.session
            .report_surface_presentation(output, SurfacePresentationResult::Presented)
            .unwrap();
        self.settle(false)
    }

    fn settle(&mut self, may_query: bool) -> HostFrameReport {
        let scene = self.scene;
        commit(
            self.session
                .begin_native_host_frame(|query| {
                    assert!(may_query, "unexpected receiver query: {query:?}");
                    let scene = scene.unwrap();
                    match query {
                        NativeReceiverQuery::WindowHit(_) => NativeReceiverAnswer::WindowHit(
                            NativeWindowHit::Surface(scene.artifact),
                        ),
                        NativeReceiverQuery::Surface(query)
                            if *query.purpose() == NativeReceiverPurpose::HoverHit =>
                        {
                            query.clear_hover_lane(&scene.tab).map_or(
                                NativeReceiverAnswer::Unknown,
                                NativeReceiverAnswer::ClearHoverLane,
                            )
                        }
                        NativeReceiverQuery::Surface(query) => {
                            NativeReceiverAnswer::Dock(query.bind_receiver(&scene.tab).unwrap())
                        }
                    }
                })
                .unwrap(),
        )
    }

    fn edge(
        &mut self,
        point: PhysicalPosition<f64>,
        hover: PointerWindowRoute,
        button: Option<ElementState>,
    ) {
        self.time += Duration::from_millis(10);
        let device_id = DeviceId::dummy();
        let facts = PointerEventFacts {
            desktop_position: Some(point),
            hover,
            capture: if button == Some(ElementState::Released) {
                PointerWindowRoute::None
            } else {
                PointerWindowRoute::Window(WindowId::from(WINDOW))
            },
            ..Default::default()
        };
        let event = button.map_or(
            WindowEvent::CursorMoved {
                device_id,
                position: point,
                facts,
            },
            |state| WindowEvent::MouseInput {
                device_id,
                state,
                button: MouseButton::Left,
                facts,
                primary_press: None,
            },
        );
        self.pointer
            .record_bound_event(
                self.windows.binding(WindowId::from(WINDOW)).unwrap(),
                &event,
                ModifiersState::empty(),
                None,
                NativePointerContext {
                    windows: &self.windows,
                    session: &mut self.session,
                    config: &DockInputConfig::default(),
                    work_areas: &self.work_areas,
                    provisional: self.provisional,
                    now: self.time,
                },
            )
            .unwrap();
    }

    fn press_tab(&mut self) {
        let point = self.scene.unwrap().tab.center();
        self.edge(
            PhysicalPosition::new(100.0 + point.x(), 80.0 + point.y()),
            PointerWindowRoute::Window(WindowId::from(WINDOW)),
            Some(ElementState::Pressed),
        );
        self.settle(true);
    }

    fn start_drag_over_foreign(
        &mut self,
        point: PhysicalPosition<f64>,
    ) -> (PointerId, NativeDragTearOff) {
        self.press_tab();
        self.edge(point, PointerWindowRoute::Foreign, None);
        self.settle(false);
        self.paint();
        self.edge(point, PointerWindowRoute::Foreign, None);
        self.settle(false);
        let preview = self.session.native_drag_tear_off_preview().unwrap();
        assert_eq!(preview.preview_kind, NativeDragPreviewKind::Native);
        assert!(preview.placement.is_some());
        (preview.pointer, preview.key)
    }
}

fn commit(mut frame: DockspaceHostFrame<'_>) -> HostFrameReport {
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap()
}

#[test]
fn secondary_mouse_press_cancels_the_committed_native_drag() {
    let mut fixture = Fixture::new();
    let (pointer, drag) = fixture.start_drag_over_foreign(PhysicalPosition::new(940.0, 250.0));
    assert_eq!(
        fixture.session.native_pointer_gesture_source().unwrap().0,
        pointer
    );
    let window = fixture.windows.binding(WindowId::from(WINDOW)).unwrap();
    let event = WindowEvent::MouseInput {
        device_id: DeviceId::dummy(),
        state: ElementState::Pressed,
        button: MouseButton::Right,
        facts: PointerEventFacts::default(),
        primary_press: None,
    };
    assert!(
        fixture
            .pointer
            .record_bound_event(
                window,
                &event,
                ModifiersState::empty(),
                None,
                NativePointerContext {
                    windows: &fixture.windows,
                    session: &mut fixture.session,
                    config: &DockInputConfig::default(),
                    work_areas: &fixture.work_areas,
                    provisional: fixture.provisional,
                    now: fixture.time + Duration::from_millis(1),
                },
            )
            .unwrap()
    );
    fixture.settle(false);
    assert!(fixture.session.native_pointer_gesture_source().is_none());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::Retired
    );
}

#[test]
fn foreign_input_uses_each_edges_work_area_without_hitting_covered_dock_receivers() {
    let mut fixture = Fixture::new();
    let move_over_root = PhysicalPosition::new(420.0, 320.0);
    let (pointer, key) = fixture.start_drag_over_foreign(move_over_root);
    fixture.provisional = Some((pointer, key));
    fixture.paint();
    fixture.edge(
        PhysicalPosition::new(move_over_root.x + 1.0, move_over_root.y),
        PointerWindowRoute::Foreign,
        Some(ElementState::Released),
    );
    let mut report = fixture.settle(false);
    assert!(report.take_native_effects().iter().any(|effect| matches!(
        effect.operation(),
        NativeEffectOperation::CreateWindow {
            drag_tear_off: Some(drag),
            ..
        } if *drag == key
    )));
    assert_eq!(fixture.session.view().item(TAB).unwrap().surface(), SURFACE);
}

#[test]
fn only_the_matching_active_pointer_can_attach_a_retained_drag_key() {
    let mut fixture = Fixture::new();
    let inside_root = PhysicalPosition::new(420.0, 320.0);
    let (pointer, key) = fixture.start_drag_over_foreign(inside_root);
    fixture.edge(inside_root, PointerWindowRoute::Foreign, None);
    assert!(fixture.session.has_pending_native_input());
    assert_eq!(fixture.session.native_drag_tear_off(), None);

    let point = PhysicalPoint::new(900.0, 320.0).unwrap();
    let work_area = fixture
        .work_areas
        .binding_at(&fixture.session, point)
        .unwrap();
    let input = |pointer, hover, work_area, capture| {
        NativePointerInput::new(
            pointer,
            NativePointerEvent::Moved,
            NativeDesktopPointerLocation::new(
                NativeDesktopPosition::Exact(point),
                hover,
                work_area,
            ),
            NativePointerOwner::Unknown,
            capture,
        )
    };
    let unknown = NativePointerOwner::Unknown;
    let outside = input(
        pointer,
        NativePointerHover::OutsideAll,
        Some(work_area),
        unknown,
    );
    let foreign = input(pointer, NativePointerHover::Foreign, None, unknown);
    let other_pointer = input(
        PointerId::new(u64::MAX),
        NativePointerHover::Foreign,
        None,
        unknown,
    );
    let blocked = input(
        pointer,
        NativePointerHover::Foreign,
        None,
        NativePointerOwner::Foreign,
    );
    let config = DockInputConfig::default();
    let mut cx = NativePointerContext {
        windows: &fixture.windows,
        session: &mut fixture.session,
        config: &config,
        work_areas: &fixture.work_areas,
        provisional: Some((pointer, key)),
        now: fixture.time,
    };
    assert_eq!(
        cx.with_tear_off(outside),
        outside.with_native_tear_off(work_area, Some(key))
    );
    assert_eq!(
        cx.with_tear_off(foreign),
        foreign.with_native_tear_off(work_area, Some(key))
    );
    assert_eq!(cx.with_tear_off(blocked), blocked);
    assert_eq!(
        cx.with_tear_off(other_pointer),
        other_pointer.with_native_tear_off(work_area, None)
    );

    fixture.settle(false);
    fixture
        .pointer
        .cancel_pointer(pointer, &mut fixture.session, fixture.time)
        .unwrap();
    fixture.settle(false);
    cx = NativePointerContext {
        session: &mut fixture.session,
        windows: &fixture.windows,
        config: &config,
        work_areas: &fixture.work_areas,
        provisional: Some((pointer, key)),
        now: fixture.time,
    };
    assert_eq!(
        cx.session.native_drag_tear_off_status(key),
        NativeDragTearOffStatus::Retired
    );
    assert_eq!(cx.with_tear_off(outside), outside);
    assert_eq!(
        cx.with_tear_off(foreign),
        foreign.with_native_tear_off(work_area, None)
    );
}
