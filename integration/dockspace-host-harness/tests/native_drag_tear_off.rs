//! Native drag intent preserves real hover facts and exact first-live ownership.

use std::time::Duration;

use dockspace::geometry::{
    LogicalPoint, LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect, PhysicalSize, ScaleFactor,
};
use dockspace::host::OwnedDragPreview;
use dockspace::model::{
    DockMoveSource, DockspaceAxis, DockspaceContainedLayout, DockspaceLayout, DockspaceNode,
    DockspaceRootLayout, DockspaceSurfaceLayout, DockspaceTabView, FloatingPresentationId, ItemId,
    NativeWindowPlacement, RootId, SurfaceId, TabLabel, WorkspaceVersion,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    DockspaceHostFrame, DockspaceSession, HostFrameReport,
    native::{
        HostWindowToken, HostWorkAreaToken, NativeCreateEffectAcknowledgement,
        NativeCreateReadiness, NativeDesktopPointerLocation, NativeDesktopPosition,
        NativeDragPreviewKind, NativeDragTearOff, NativeDragTearOffStatus,
        NativeEffectAcknowledgement, NativeEffectOperation, NativeEffectRequest,
        NativeHostCapabilities, NativeHostCapability, NativeLocalPointerFact,
        NativeLocalPointerLocation, NativeLocalToDesktopHandoff, NativePointerEvent,
        NativePointerHover, NativePointerInput, NativePointerOwner, NativePointerRoster,
        NativeReceiverAnswer, NativeReceiverPurpose, NativeReceiverQuery, NativeSurfaceBinding,
        NativeSurfacePlacement, NativeWindowFacts, NativeWindowHit, NativeWindowInputState,
        NativeWindowPresentationState, NativeWindows, NativeWorkAreaBinding, NativeWorkAreaFacts,
        NativeWorkAreaRoster, TearOffMode,
    },
    paint::{
        DockspacePreviewVisual, DockspaceReceiverDescriptor, PaintedSurfaceOutput,
        SurfacePaintProgramOperation, SurfacePaintProgramStep, SurfacePresentationArtifact,
        SurfacePresentationResult, SurfaceUnavailableReason, UniformSurfaceMetrics,
    },
    pointer::{
        PointerButton, PointerCancelReason, PointerDeviceKind, PointerEventMetadata, PointerId,
    },
};
use dockspace_host_harness::{OwnedRecord, RecordingRenderer};

const HOST: SurfaceId = SurfaceId::new(1);
const ROOT: RootId = RootId::new(1);
const RETAINED: ItemId = ItemId::new(1);
const MOVED: ItemId = ItemId::new(2);
const POINTER: PointerId = PointerId::new(7);

#[derive(Clone, Copy)]
struct Scene {
    binding: NativeSurfaceBinding,
    artifact: SurfacePresentationArtifact,
    tab: DockspaceReceiverDescriptor,
    group: Option<DockspaceReceiverDescriptor>,
    splitter: Option<DockspaceReceiverDescriptor>,
    group_grip_width: f64,
    center: Option<DockspaceReceiverDescriptor>,
    native_placement: Option<PhysicalRect>,
}

struct Fixture {
    session: DockspaceSession,
    root: NativeSurfaceBinding,
    scene: Scene,
    tab: TabLabel<'static>,
    clock: u64,
}

impl Fixture {
    fn new() -> Self {
        Self::with_content(
            DockspaceNode::central_tabs_with_selection([RETAINED, MOVED], Some(MOVED)).unwrap(),
            TabLabel::Item(MOVED),
        )
    }

    fn with_content(content: DockspaceNode, tab: TabLabel<'static>) -> Self {
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            HOST,
            DockspaceRootLayout::new(ROOT, content),
        )])
        .unwrap();
        Self::with_layout(layout, tab)
    }

    fn with_layout(layout: DockspaceLayout, tab: TabLabel<'static>) -> Self {
        Self::with_capabilities(layout, tab, NativeHostCapabilities::none_supported())
    }

    fn with_capabilities(
        layout: DockspaceLayout,
        tab: TabLabel<'static>,
        capabilities: NativeHostCapabilities,
    ) -> Self {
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
        .fold(capabilities, NativeHostCapabilities::with);
        session
            .configure_managed_native_capabilities(capabilities)
            .unwrap();
        session
            .register_native_root(HOST, HostWindowToken::new(1))
            .unwrap();
        let registered = finish(frame(&mut session, None));
        let [root] = registered.native_bindings() else {
            panic!("the root must have exactly one native binding");
        };
        let root = *root;
        session
            .report_managed_native_snapshot([(root, window_facts(root_bounds()))], work_areas())
            .unwrap();
        finish(frame(&mut session, None));
        let (scene, output) = paint_tab(frame(&mut session, None), root, root_bounds(), tab);
        session
            .report_surface_presentation(output, SurfacePresentationResult::Presented)
            .unwrap();
        finish(frame(&mut session, Some(scene)));
        Self {
            session,
            root,
            scene,
            tab,
            clock: 0,
        }
    }

    fn settle(&mut self) -> HostFrameReport {
        finish(frame(&mut self.session, Some(self.scene)))
    }

    fn work_area(&self) -> NativeWorkAreaBinding {
        self.session
            .native_work_area(HostWorkAreaToken::new(1))
            .unwrap()
    }

    fn input(
        &mut self,
        event: NativePointerEvent,
        position: NativeDesktopPosition,
        hover: NativePointerHover,
        capture: NativePointerOwner,
    ) -> NativePointerInput {
        self.clock += 10;
        let location = NativeDesktopPointerLocation::new(
            position,
            hover,
            (hover == NativePointerHover::OutsideAll).then(|| self.work_area()),
        );
        NativePointerInput::new(
            POINTER,
            event,
            location,
            NativePointerOwner::Native(self.root.window()),
            capture,
        )
        .with_metadata(PointerEventMetadata::new(
            PointerDeviceKind::Mouse,
            Duration::from_millis(self.clock),
        ))
    }

    fn press(&mut self) -> NativePointerInput {
        self.press_at(self.scene.tab.center())
    }

    fn press_at(&mut self, point: LogicalPoint) -> NativePointerInput {
        self.input(
            NativePointerEvent::ButtonPressed(PointerButton::Primary),
            NativeDesktopPosition::Exact(
                PhysicalPoint::new(root_bounds().x() + point.x(), root_bounds().y() + point.y())
                    .unwrap(),
            ),
            NativePointerHover::Dock(self.root.window()),
            NativePointerOwner::Native(self.root.window()),
        )
    }

    fn outside(
        &mut self,
        event: NativePointerEvent,
        hover: NativePointerHover,
        capture: NativePointerOwner,
    ) -> NativePointerInput {
        self.input(
            event,
            NativeDesktopPosition::Exact(outside_point()),
            hover,
            capture,
        )
    }

    fn present_source(&mut self) -> HostFrameReport {
        let (scene, output) = paint_tab(
            frame(&mut self.session, Some(self.scene)),
            self.root,
            root_bounds(),
            self.tab,
        );
        self.scene = scene;
        self.session
            .report_surface_presentation(output, SurfacePresentationResult::Presented)
            .unwrap();
        self.settle()
    }

    fn start_drag(&mut self) -> NativeDragTearOff {
        let press = self.press();
        self.start_drag_with_press(press)
    }

    fn start_drag_with_press(&mut self, press: NativePointerInput) -> NativeDragTearOff {
        let moved = self.outside(
            NativePointerEvent::Moved,
            NativePointerHover::OutsideAll,
            NativePointerOwner::Native(self.root.window()),
        );
        self.session
            .record_native_pointer_batch([press, moved])
            .unwrap();
        assert!(self.session.native_drag_tear_off().is_none());
        assert!(self.present_source().take_native_effects().is_empty());
        let drag = self
            .session
            .native_drag_tear_off()
            .expect("the committed drag has an identity");
        let moved = self.outside(
            NativePointerEvent::Moved,
            NativePointerHover::OutsideAll,
            NativePointerOwner::Native(self.root.window()),
        );
        self.session.record_native_pointer(moved).unwrap();
        assert!(self.session.native_drag_tear_off().is_none());
        assert!(self.present_source().take_native_effects().is_empty());
        assert_eq!(self.session.native_drag_tear_off(), Some(drag));
        drag
    }

    fn foreign_release(&mut self, drag: Option<NativeDragTearOff>) -> NativePointerInput {
        self.outside(
            NativePointerEvent::ButtonReleased(PointerButton::Primary),
            NativePointerHover::Foreign,
            NativePointerOwner::None,
        )
        .with_native_tear_off(self.work_area(), drag)
    }

    fn move_over_foreign_blocker(&mut self) {
        let moved = self.outside(
            NativePointerEvent::Moved,
            NativePointerHover::Foreign,
            NativePointerOwner::Native(self.root.window()),
        );
        self.session.record_native_pointer(moved).unwrap();
        assert!(self.settle().take_native_effects().is_empty());
    }

    fn paint_waiting_native_cue(&mut self) -> PaintedSurfaceOutput {
        self.move_over_foreign_blocker();
        let moved = self.outside(
            NativePointerEvent::Moved,
            NativePointerHover::OutsideAll,
            NativePointerOwner::Unknown,
        );
        self.session.record_native_pointer(moved).unwrap();
        assert!(self.settle().repaint_surfaces().contains(&HOST));
        let (scene, output) = paint_tab(
            frame(&mut self.session, Some(self.scene)),
            self.root,
            root_bounds(),
            self.tab,
        );
        self.scene = scene;
        output
    }

    fn release_request(&mut self, release: NativePointerInput) -> NativeEffectRequest {
        let before = self.session.version();
        self.session.record_native_pointer(release).unwrap();
        assert!(self.session.native_drag_tear_off().is_none());
        let report = self.settle();
        self.take_request(report, before)
    }

    fn take_request(
        &mut self,
        mut report: HostFrameReport,
        before: WorkspaceVersion,
    ) -> NativeEffectRequest {
        for _ in 0..3 {
            self.assert_source(before);
            let effects = report.take_native_effects();
            if !effects.is_empty() {
                let [effect] = effects.try_into().unwrap();
                assert!(matches!(
                    effect.operation(),
                    NativeEffectOperation::CreateWindow { .. }
                ));
                return effect;
            }
            assert!(
                self.session.has_pending_presentation(),
                "release must await its exact preview"
            );
            report = self.present_source();
        }
        panic!("presenting the exact source preview must settle native release");
    }

    fn assert_source(&self, before: WorkspaceVersion) {
        assert_eq!(self.session.version(), before);
        let view = self.session.view();
        for item in [RETAINED, MOVED] {
            let location = view.item(item).unwrap();
            assert_eq!(
                (location.surface(), location.root(), location.contained()),
                (HOST, ROOT, None)
            );
        }
        if self.tab != TabLabel::Item(MOVED) {
            return;
        }
        assert_eq!(
            view.item(MOVED)
                .unwrap()
                .tabs()
                .expect("item is an inline tab")
                .items()
                .collect::<Vec<_>>(),
            &[RETAINED, MOVED]
        );
        assert_eq!(
            view.item(MOVED)
                .unwrap()
                .tabs()
                .expect("item is an inline tab")
                .selected()
                .and_then(|tab| tab.item()),
            Some(MOVED)
        );
    }

    fn observe(
        &mut self,
        child: NativeSurfaceBinding,
        placement: PhysicalRect,
        readiness: NativeCreateReadiness,
        acknowledgement: Option<NativeCreateEffectAcknowledgement>,
    ) {
        let presentation = if readiness == NativeCreateReadiness::Created {
            NativeWindowPresentationState::Hidden
        } else {
            NativeWindowPresentationState::Visible
        };
        self.session
            .report_managed_native_snapshot(
                [
                    (self.root, window_facts(root_bounds())),
                    (
                        child,
                        window_facts(placement)
                            .with_presentation(presentation)
                            .with_create_readiness(readiness, acknowledgement),
                    ),
                ],
                work_areas(),
            )
            .unwrap();
        let mut report = self.settle();
        assert!(report.native_admissions().is_empty());
        assert!(report.take_native_effects().is_empty());
    }
}

fn root_bounds() -> PhysicalRect {
    PhysicalRect::new(100.0, 80.0, 640.0, 480.0).unwrap()
}

fn outside_point() -> PhysicalPoint {
    PhysicalPoint::new(1_100.0, 700.0).unwrap()
}

fn window_facts(bounds: PhysicalRect) -> NativeWindowFacts {
    let scale = ScaleFactor::new(1.0).unwrap();
    NativeWindowFacts::live()
        .with_outer_bounds(bounds)
        .with_content_bounds(bounds)
        .with_native_scale_factor(scale)
        .with_presentation_scale_factor(scale)
        .with_input(NativeWindowInputState::ReceivesInput, None)
        .with_presentation(NativeWindowPresentationState::Visible)
}

fn work_areas() -> NativeWorkAreaRoster {
    NativeWorkAreaRoster::Exact(vec![NativeWorkAreaFacts::new(
        HostWorkAreaToken::new(1),
        PhysicalRect::new(0.0, 0.0, 1_920.0, 1_080.0).unwrap(),
        ScaleFactor::new(1.0).unwrap(),
    )])
}

fn frame(session: &mut DockspaceSession, scene: Option<Scene>) -> DockspaceHostFrame<'_> {
    frame_with_scenes(session, scene.as_slice())
}

fn frame_with_scenes<'a>(
    session: &'a mut DockspaceSession,
    scenes: &[Scene],
) -> DockspaceHostFrame<'a> {
    let scenes = scenes.to_vec();
    let frame = session
        .begin_native_host_frame(move |query| match query {
            NativeReceiverQuery::WindowHit(query) => scenes
                .iter()
                .find(|scene| query.window() == scene.binding.window())
                .map_or(NativeReceiverAnswer::Unknown, |scene| {
                    NativeReceiverAnswer::WindowHit(NativeWindowHit::Surface(scene.artifact))
                }),
            NativeReceiverQuery::Surface(query) => {
                let Some(scene) = scenes
                    .iter()
                    .find(|scene| query.matches_native_binding(scene.binding))
                else {
                    return NativeReceiverAnswer::Unknown;
                };
                if matches!(query.purpose(), NativeReceiverPurpose::HoverHit) {
                    if let Some(center) = scene.center.as_ref().filter(|center| {
                        query
                            .point()
                            .is_some_and(|point| center.bounds().contains(point))
                    }) {
                        return query
                            .bind_receiver(center)
                            .map_or(NativeReceiverAnswer::Unknown, NativeReceiverAnswer::Dock);
                    }
                    query.clear_hover_lane(&scene.tab).map_or(
                        NativeReceiverAnswer::Unknown,
                        NativeReceiverAnswer::ClearHoverLane,
                    )
                } else {
                    let receiver = [scene.group.as_ref(), scene.splitter.as_ref()]
                        .into_iter()
                        .flatten()
                        .find(|receiver| {
                            query
                                .point()
                                .is_some_and(|point| receiver.bounds().contains(point))
                        })
                        .unwrap_or(&scene.tab);
                    query
                        .bind_receiver(receiver)
                        .map_or(NativeReceiverAnswer::Unknown, NativeReceiverAnswer::Dock)
                }
            }
        })
        .unwrap();
    #[cfg(feature = "motion")]
    let frame = {
        let mut frame = frame;
        frame
            .set_motion(dockspace::motion::MotionFrame {
                now: Duration::from_secs(1),
                settings: dockspace::motion::MotionSettings::default(),
                preference: dockspace::motion::MotionPreference::Reduced,
            })
            .unwrap();
        frame
    };
    frame
}

fn finish(mut frame: DockspaceHostFrame<'_>) -> HostFrameReport {
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap()
}

fn paint(
    session: &mut DockspaceSession,
    scene: Option<Scene>,
    binding: NativeSurfaceBinding,
    bounds: PhysicalRect,
) -> (Scene, PaintedSurfaceOutput) {
    paint_tab(
        frame(session, scene),
        binding,
        bounds,
        TabLabel::Item(MOVED),
    )
}

fn paint_tab(
    mut frame: DockspaceHostFrame<'_>,
    binding: NativeSurfaceBinding,
    bounds: PhysicalRect,
    label: TabLabel<'_>,
) -> (Scene, PaintedSurfaceOutput) {
    frame
        .measure_surface(
            binding.surface(),
            UniformSurfaceMetrics::new(
                LogicalRect::new(0.0, 0.0, bounds.width(), bounds.height()).unwrap(),
                LogicalSize::new(32.0, 24.0).unwrap(),
                80.0,
            )
            .unwrap(),
        )
        .unwrap();
    let plan = frame.paint_plan(binding.surface()).unwrap().unwrap();
    let mut tab = None;
    let mut group = None;
    let mut splitter = None;
    let mut group_grip_width = 0.0;
    let native_placement = plan
        .drag_preview()
        .and_then(|preview| OwnedDragPreview::from(preview).native_placement());
    plan.visit_surface_program(|step| {
        if let SurfacePaintProgramStep::Operation {
            operation: SurfacePaintProgramOperation::Tab(record),
            ..
        } = step
            && record.label() == label
        {
            tab = plan.receiver_for_tab_body(record);
        }
        if group.is_none()
            && let SurfacePaintProgramStep::Operation {
                operation: SurfacePaintProgramOperation::TabBar(bar),
                ..
            } = step
            && bar.members().any(|member| member.label() == label)
        {
            group_grip_width = bar.group_grip_bounds().map_or(0.0, LogicalRect::width);
            group = bar
                .group_drag_regions()
                .find_map(|region| plan.receiver_for_tab_group_drag_region(region));
        }
        if let SurfacePaintProgramStep::Operation {
            operation: SurfacePaintProgramOperation::Splitter(record),
            ..
        } = step
        {
            splitter = splitter.or_else(|| plan.receiver_for_splitter(record));
        }
        Ok::<(), ()>(())
    })
    .unwrap();
    let tab = tab.expect("the tab has a presented receiver");
    let center = match label {
        TabLabel::Item(item) => plan.center_drop_receiver_for_item(item),
        TabLabel::Layout { .. } => None,
    };
    let (recording, receipt) = RecordingRenderer::execute(plan).unwrap();
    assert!(recording.records.contains(&OwnedRecord::Receiver(tab)));
    frame.confirm_surface_painted(receipt).unwrap();
    let mut report = finish(frame);
    assert!(report.native_admissions().is_empty());
    assert!(report.take_native_effects().is_empty());
    let [output] = report.take_painted_outputs().try_into().unwrap();
    assert!(output.matches_native_binding(binding));
    (
        Scene {
            binding,
            artifact: output.presentation_artifact(),
            tab,
            group,
            splitter,
            group_grip_width,
            center,
            native_placement,
        },
        output,
    )
}

fn requested_window(effect: &NativeEffectRequest) -> (NativeSurfaceBinding, PhysicalRect) {
    match effect.operation() {
        NativeEffectOperation::CreateWindow {
            binding, placement, ..
        } => (*binding, *placement),
        operation => panic!("expected native creation, got {operation:?}"),
    }
}

fn requested_drag(operation: &NativeEffectOperation) -> Option<NativeDragTearOff> {
    match operation {
        NativeEffectOperation::CreateWindow { drag_tear_off, .. } => *drag_tear_off,
        operation => panic!("expected native creation, got {operation:?}"),
    }
}

fn accept(effect: NativeEffectRequest) -> NativeCreateEffectAcknowledgement {
    let Some(NativeEffectAcknowledgement::Create(acknowledgement)) = effect.accepted() else {
        panic!("native creation must retain its exact acknowledgement");
    };
    acknowledgement
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct WindowKey {
    handle: u64,
    generation: u64,
}

#[test]
fn foreign_intent_adopts_the_same_resource_and_waits_for_exact_first_live() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let moved = fixture
        .outside(
            NativePointerEvent::Moved,
            NativePointerHover::Foreign,
            NativePointerOwner::Native(fixture.root.window()),
        )
        .with_native_tear_off(fixture.work_area(), Some(drag));
    fixture.session.record_native_pointer(moved).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    let preview = fixture.session.native_drag_tear_off_preview().unwrap();
    assert_eq!(preview.key, drag);
    assert_eq!(preview.pointer, POINTER);
    assert_eq!(preview.host_surface, HOST);
    assert_ne!(preview.target_surface, HOST);
    assert_eq!(preview.preview_kind, NativeDragPreviewKind::Native);
    assert_eq!(preview.mode, TearOffMode::CreateNewWindow);
    assert_eq!(preview.content_placement, preview.placement);
    let placement = preview.placement.unwrap();
    assert_eq!(preview.payload.items, [MOVED]);
    assert_eq!(preview.payload.selected_item, Some(MOVED));
    assert_eq!(preview.payload.tab_labels, [TabLabel::Item(MOVED)]);
    assert!(preview.payload.subtree.is_none());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::Active
    );
    let key = WindowKey {
        handle: 42,
        generation: 3,
    };
    let resource = Box::new(42_u64);
    let allocation = std::ptr::from_ref(resource.as_ref());
    let mut provisional = Some((drag, key, resource));
    let mut windows = NativeWindows::new();
    assert!(fixture.present_source().take_native_effects().is_empty());
    assert_eq!(fixture.scene.native_placement, Some(placement));
    assert_eq!(fixture.session.native_drag_tear_off(), Some(drag));
    assert_eq!(
        fixture
            .session
            .native_pointer_capture_request()
            .unwrap()
            .source_binding(),
        fixture.root
    );
    let release = fixture.foreign_release(Some(drag));
    let effect = fixture.release_request(release);
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    let (child, placement) = requested_window(&effect);
    assert!(fixture.session.native_drag_tear_off().is_none());
    assert!(fixture.session.native_drag_tear_off_preview().is_none());
    let pending = NativeDragTearOffStatus::PendingCreate {
        binding: child.window(),
    };
    assert_eq!(fixture.session.native_drag_tear_off_status(drag), pending);
    assert!(fixture.session.has_pending_native_create());
    let dispatch = effect.begin_dispatch();
    assert_eq!(requested_drag(dispatch.operation()), Some(drag));
    let (owner, key, resource) = provisional.take().unwrap();
    assert_eq!(requested_drag(dispatch.operation()), Some(owner));
    windows.insert(child, key, resource).unwrap();
    assert_eq!(windows.binding(key), Some(child.window()));
    assert_eq!(
        std::ptr::from_ref(windows.get(child).unwrap().as_ref()),
        allocation
    );
    let awaiting = dispatch.await_observation();
    assert_eq!(requested_drag(awaiting.operation()), Some(drag));
    fixture.observe(
        child,
        placement,
        NativeCreateReadiness::Created,
        Some(accept(awaiting)),
    );
    fixture.assert_source(before);
    fixture.observe(child, placement, NativeCreateReadiness::Prepared, None);
    assert_eq!(fixture.session.native_drag_tear_off_status(drag), pending);
    fixture.assert_source(before);
    let (_, output) = paint(&mut fixture.session, Some(fixture.scene), child, placement);
    fixture.assert_source(before);
    fixture
        .session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();
    let mut admitted = fixture.settle();
    assert_eq!(admitted.native_admissions(), &[child]);
    let [feedback] = admitted.manipulation_feedback() else {
        panic!("first-live admission must finish its originating manipulation");
    };
    assert_eq!(
        feedback.status(),
        dockspace::runtime::pointer::DockspaceManipulationStatus::Delivered(
            dockspace::runtime::pointer::DockspaceManipulationDelivery::Native,
        ),
    );
    assert!(!fixture.session.has_pending_native_create());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::Retired
    );
    assert_eq!(
        fixture.session.view().item(MOVED).unwrap().surface(),
        child.surface()
    );
    assert_eq!(
        fixture.session.view().item(RETAINED).unwrap().surface(),
        HOST
    );
    assert_eq!(windows.iter().count(), 1);
    assert_eq!(
        std::ptr::from_ref(windows.get(child).unwrap().as_ref()),
        allocation
    );
    for effect in admitted.take_native_effects() {
        assert!(
            matches!(effect.operation(), NativeEffectOperation::RetainChild { binding } if *binding == child)
        );
        assert!(effect.accepted().is_none());
    }
    assert!(fixture.settle().native_admissions().is_empty());
}

#[test]
fn presented_native_cue_allows_pixel_motion_and_release_without_source_repaint() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let original = fixture.scene.native_placement.unwrap();
    for delta in [1.0, 2.0] {
        let point = PhysicalPoint::new(outside_point().x() + delta, outside_point().y()).unwrap();
        let moved = fixture.input(
            NativePointerEvent::Moved,
            NativeDesktopPosition::Exact(point),
            NativePointerHover::OutsideAll,
            NativePointerOwner::Unknown,
        );
        fixture.session.record_native_pointer(moved).unwrap();
        let mut motion = frame(&mut fixture.session, Some(fixture.scene));
        let borrowed = motion
            .paint_plan(HOST)
            .unwrap()
            .unwrap()
            .drag_preview()
            .unwrap();
        let visual = borrowed.visual();
        let owned = OwnedDragPreview::from(borrowed);
        let mut report = finish(motion);
        assert!(report.take_native_effects().is_empty());
        assert!(
            !report.repaint_surfaces().contains(&HOST),
            "motion by {delta} px woke the source"
        );
        let preview = fixture.session.native_drag_tear_off_preview().unwrap();
        assert_eq!(preview.key, drag);
        let placement = preview.placement.unwrap();
        assert_eq!(placement.x(), original.x() + delta);
        assert_eq!(
            visual,
            DockspacePreviewVisual::Native {
                host_surface: HOST,
                target_surface: preview.target_surface,
                placement,
            }
        );
        assert_eq!(owned.native_placement(), Some(placement));
    }

    let point = PhysicalPoint::new(outside_point().x() + 3.0, outside_point().y()).unwrap();
    let release = fixture.input(
        NativePointerEvent::ButtonReleased(PointerButton::Primary),
        NativeDesktopPosition::Exact(point),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    fixture.session.record_native_pointer(release).unwrap();
    let [effect] = fixture.settle().take_native_effects().try_into().unwrap();
    let effect: NativeEffectRequest = effect;
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    assert_eq!(requested_window(&effect).1.x(), original.x() + 3.0);
    assert!(!fixture.session.has_pending_presentation());
    fixture.assert_source(before);
    accept(effect);
}

#[test]
fn a_late_source_presentation_still_proves_the_same_native_cue() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let output = fixture.paint_waiting_native_cue();
    let original = fixture.scene.native_placement.unwrap();

    let moved = fixture.input(
        NativePointerEvent::Moved,
        NativeDesktopPosition::Exact(
            PhysicalPoint::new(outside_point().x() + 1.0, outside_point().y()).unwrap(),
        ),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    fixture.session.record_native_pointer(moved).unwrap();
    assert!(!fixture.settle().repaint_surfaces().contains(&HOST));
    fixture
        .session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();

    let release = fixture.input(
        NativePointerEvent::ButtonReleased(PointerButton::Primary),
        NativeDesktopPosition::Exact(
            PhysicalPoint::new(outside_point().x() + 2.0, outside_point().y()).unwrap(),
        ),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    fixture.session.record_native_pointer(release).unwrap();
    let [effect] = fixture.settle().take_native_effects().try_into().unwrap();
    let effect: NativeEffectRequest = effect;
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    assert_eq!(requested_window(&effect).1.x(), original.x() + 2.0);
    fixture.assert_source(before);
    accept(effect);
}

#[test]
fn pending_native_release_projects_the_final_placement() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let output = fixture.paint_waiting_native_cue();
    let original = fixture.scene.native_placement.unwrap();
    let release = fixture.input(
        NativePointerEvent::ButtonReleased(PointerButton::Primary),
        NativeDesktopPosition::Exact(
            PhysicalPoint::new(outside_point().x() + 1.0, outside_point().y()).unwrap(),
        ),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    fixture.session.record_native_pointer(release).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::PendingRelease
    );
    assert!(fixture.session.native_drag_tear_off().is_none());
    let preview = fixture.session.native_drag_tear_off_preview().unwrap();
    assert_eq!(preview.key, drag);
    assert_eq!(preview.host_surface, HOST);
    assert_eq!(preview.preview_kind, NativeDragPreviewKind::Native);
    assert_eq!(preview.mode, TearOffMode::CreateNewWindow);
    assert_eq!(preview.payload.items, [MOVED]);
    let target_surface = preview.target_surface;
    let placement = preview.placement.unwrap();
    assert_eq!(placement.x(), original.x() + 1.0);
    assert_eq!(preview.content_placement, Some(placement));
    let mut inspection = frame(&mut fixture.session, Some(fixture.scene));
    assert_eq!(
        inspection
            .paint_plan(HOST)
            .unwrap()
            .unwrap()
            .drag_preview()
            .unwrap()
            .visual(),
        DockspacePreviewVisual::Native {
            host_surface: HOST,
            target_surface,
            placement
        }
    );
    assert!(finish(inspection).take_native_effects().is_empty());

    fixture
        .session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();
    let [effect] = fixture.settle().take_native_effects().try_into().unwrap();
    let effect: NativeEffectRequest = effect;
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    assert_eq!(requested_window(&effect).1, placement);
    assert!(fixture.session.native_drag_tear_off_preview().is_none());
    fixture.assert_source(before);
    accept(effect);
}

#[test]
fn pending_native_release_retries_after_its_output_is_superseded() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let old = fixture.paint_waiting_native_cue();
    let old_artifact = old.presentation_artifact();
    let placement = fixture.scene.native_placement.unwrap();
    let release = fixture.outside(
        NativePointerEvent::ButtonReleased(PointerButton::Primary),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    fixture.session.record_native_pointer(release).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::PendingRelease
    );

    let mut measured = frame(&mut fixture.session, Some(fixture.scene));
    measured
        .measure_surface(
            HOST,
            UniformSurfaceMetrics::new(
                LogicalRect::new(0.0, 0.0, root_bounds().width(), root_bounds().height()).unwrap(),
                LogicalSize::new(32.0, 24.0).unwrap(),
                103.0,
            )
            .unwrap(),
        )
        .unwrap();
    assert!(finish(measured).take_native_effects().is_empty());
    fixture
        .session
        .report_surface_presentation(old, SurfacePresentationResult::Presented)
        .unwrap();
    let mut report = fixture.settle();
    assert!(report.take_native_effects().is_empty());
    assert!(
        report
            .surface_presentation_commits()
            .iter()
            .any(|commit| commit.settles(old_artifact))
    );
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::PendingRelease
    );
    assert!(report.repaint_surfaces().contains(&HOST));
    fixture.assert_source(before);

    let mut replacement = frame(&mut fixture.session, Some(fixture.scene));
    let plan = replacement.paint_plan(HOST).unwrap().unwrap();
    assert!(!plan.is_presented());
    let receipt = plan.execute_surface_program(|_| Ok::<(), ()>(())).unwrap();
    replacement.confirm_surface_painted(receipt).unwrap();
    let mut painted = finish(replacement);
    assert!(painted.take_native_effects().is_empty());
    let [output] = painted.take_painted_outputs().try_into().unwrap();
    let replacement_artifact = output.presentation_artifact();
    fixture
        .session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();
    let mut report = fixture.settle();
    assert!(
        report
            .surface_presentation_commits()
            .iter()
            .any(|commit| commit.presents(replacement_artifact))
    );
    let [effect] = report.take_native_effects().try_into().unwrap();
    let effect: NativeEffectRequest = effect;
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    assert_eq!(requested_window(&effect).1, placement);
    fixture.assert_source(before);
    accept(effect);
}

#[test]
fn an_old_source_output_cannot_settle_release_while_its_successor_drops() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let (_, old) = paint(
        &mut fixture.session,
        Some(fixture.scene),
        fixture.root,
        root_bounds(),
    );
    let mut measured = frame(&mut fixture.session, Some(fixture.scene));
    measured
        .measure_surface(
            HOST,
            UniformSurfaceMetrics::new(
                LogicalRect::new(0.0, 0.0, root_bounds().width(), root_bounds().height()).unwrap(),
                LogicalSize::new(32.0, 24.0).unwrap(),
                103.0,
            )
            .unwrap(),
        )
        .unwrap();
    assert!(finish(measured).take_native_effects().is_empty());

    let release = fixture.outside(
        NativePointerEvent::ButtonReleased(PointerButton::Primary),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    fixture.session.record_native_pointer(release).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::PendingRelease
    );
    let mut current = frame(&mut fixture.session, Some(fixture.scene));
    let receipt = current
        .paint_plan(HOST)
        .unwrap()
        .unwrap()
        .execute_surface_program(|_| Ok::<(), ()>(()))
        .unwrap();
    current.confirm_surface_painted(receipt).unwrap();
    let [current] = finish(current).take_painted_outputs().try_into().unwrap();

    fixture
        .session
        .report_surface_presentation(old, SurfacePresentationResult::Presented)
        .unwrap();
    fixture
        .session
        .report_surface_presentation(current, SurfacePresentationResult::Dropped)
        .unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::Retired
    );
    assert!(fixture.session.native_drag_tear_off_preview().is_none());
    fixture.assert_source(before);
}

#[test]
fn dropped_source_cue_retires_the_waiting_native_release_without_creating() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    fixture.move_over_foreign_blocker();
    let release = fixture.foreign_release(Some(drag));
    fixture.session.record_native_pointer(release).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::PendingRelease
    );
    let (_, output) = paint(
        &mut fixture.session,
        Some(fixture.scene),
        fixture.root,
        root_bounds(),
    );
    fixture
        .session
        .report_surface_presentation(output, SurfacePresentationResult::Dropped)
        .unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::Retired
    );
    fixture.assert_source(before);
}

#[test]
fn native_placement_keeps_the_tab_grab_and_allows_the_body_off_screen() {
    let mut fixture = Fixture::new();
    let tab = fixture.scene.tab;
    let grab = LogicalPoint::new(tab.bounds().x() + 2.0, tab.center().y()).unwrap();
    let press = fixture.press_at(grab);
    let drag = fixture.start_drag_with_press(press);
    let placement = fixture
        .session
        .native_drag_tear_off_preview()
        .unwrap()
        .placement
        .unwrap();
    let grab_x = outside_point().x() - placement.x();
    assert!(
        (0.0..fixture.scene.tab.bounds().width())
            .contains(&(grab_x - fixture.scene.group_grip_width)),
        "the grab offset must fit inside the dragged tab: {grab_x}"
    );

    let point = PhysicalPoint::new(1918.0, 1078.0).unwrap();
    let moved = fixture.input(
        NativePointerEvent::Moved,
        NativeDesktopPosition::Exact(point),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    fixture.session.record_native_pointer(moved).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    let preview = fixture.session.native_drag_tear_off_preview().unwrap();
    assert_eq!(preview.key, drag);
    let placement = preview.placement.unwrap();
    assert_eq!(placement.size(), root_bounds().size());
    assert!((1750.0..=1872.0).contains(&placement.x()));
    assert!((1020.0..=1056.0).contains(&placement.y()));
    assert!(placement.max().x() > 1920.0 && placement.max().y() > 1080.0);
}

#[test]
fn native_placement_uses_the_tab_row_for_a_contained_single_tab_grab() {
    let contained = LogicalRect::new(80.0, 100.0, 340.0, 240.0).unwrap();
    for grab_group in [false, true] {
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            HOST,
            DockspaceRootLayout::new(ROOT, DockspaceNode::central_tabs([RETAINED])),
        )
        .with_contained(DockspaceContainedLayout::new(
            FloatingPresentationId::new(1),
            DockspaceRootLayout::new(RootId::new(2), DockspaceNode::tabs([MOVED])),
            contained,
        ))])
        .unwrap();
        let mut fixture = Fixture::with_layout(layout, TabLabel::Item(MOVED));
        let tab = fixture.scene.tab;
        let grab = if grab_group {
            fixture.scene.group.unwrap().center()
        } else {
            tab.center()
        };
        let press = fixture.press_at(grab);
        fixture.start_drag_with_press(press);
        let preview = fixture.session.native_drag_tear_off_preview().unwrap();
        let placement = preview.content_placement.unwrap();
        let expected_y_offset = if grab_group {
            grab.y() - contained.y()
        } else {
            grab.y() - tab.bounds().y()
        };
        assert_eq!(outside_point().y() - placement.y(), expected_y_offset);
        if grab_group {
            assert_eq!(
                outside_point().x() - placement.x(),
                grab.x() - contained.x()
            );
        }
    }
}

#[test]
fn declared_frame_insets_align_the_provisional_client_and_create_outer_rects() {
    let mut fixture = Fixture::new();
    let areas = NativeWorkAreaRoster::Exact(vec![
        NativeWorkAreaFacts::new(
            HostWorkAreaToken::new(1),
            PhysicalRect::new(0.0, 0.0, 1920.0, 1080.0).unwrap(),
            ScaleFactor::new(1.0).unwrap(),
        )
        .with_tear_off_frame_insets(
            PhysicalSize::new(8.0, 32.0).unwrap(),
            PhysicalSize::new(6.0, 4.0).unwrap(),
        ),
    ]);
    fixture
        .session
        .report_managed_native_snapshot([(fixture.root, window_facts(root_bounds()))], areas)
        .unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    let drag = fixture.start_drag();
    let point = PhysicalPoint::new(outside_point().x(), 1078.0).unwrap();
    let moved = fixture.input(
        NativePointerEvent::Moved,
        NativeDesktopPosition::Exact(point),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    fixture.session.record_native_pointer(moved).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    let preview = fixture.session.native_drag_tear_off_preview().unwrap();
    let content = preview.content_placement.unwrap();
    let outer = preview.placement.unwrap();
    assert_eq!(content.size(), root_bounds().size());
    assert_eq!(content.x() - outer.x(), 8.0);
    assert_eq!(content.y() - outer.y(), 32.0);
    assert_eq!(outer.max().x() - content.max().x(), 6.0);
    assert_eq!(outer.max().y() - content.max().y(), 4.0);
    assert!(content.y() <= 1056.0);

    let release = fixture.input(
        NativePointerEvent::ButtonReleased(PointerButton::Primary),
        NativeDesktopPosition::Exact(point),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    let effect = fixture.release_request(release);
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    assert_eq!(requested_window(&effect).1, outer);
    accept(effect);
}

#[test]
fn native_border_hysteresis_delays_reshow_but_preserves_exact_release() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    fixture.move_over_foreign_blocker();
    let edge = root_bounds().max().x();
    for (x, hover, expected) in [
        (edge + 1.0, NativePointerHover::OutsideAll, false),
        (edge + 12.0, NativePointerHover::OutsideAll, true),
        (edge + 1.0, NativePointerHover::OutsideAll, true),
        (
            edge - 1.0,
            NativePointerHover::Dock(fixture.root.window()),
            false,
        ),
        (edge + 1.0, NativePointerHover::OutsideAll, false),
    ] {
        let input = fixture.input(
            NativePointerEvent::Moved,
            NativeDesktopPosition::Exact(PhysicalPoint::new(x, 320.0).unwrap()),
            hover,
            NativePointerOwner::Unknown,
        );
        fixture.session.record_native_pointer(input).unwrap();
        assert!(fixture.settle().take_native_effects().is_empty());
        let preview = fixture.session.native_drag_tear_off_preview().unwrap();
        assert_eq!(preview.key, drag);
        assert_eq!(
            preview.placement.is_some(),
            expected,
            "x={x}, hover={hover:?}"
        );
    }

    let release = fixture.input(
        NativePointerEvent::ButtonReleased(PointerButton::Primary),
        NativeDesktopPosition::Exact(PhysicalPoint::new(edge + 1.0, 320.0).unwrap()),
        NativePointerHover::OutsideAll,
        NativePointerOwner::Unknown,
    );
    let effect = fixture.release_request(release);
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    fixture.assert_source(before);
    accept(effect);
}

#[test]
fn explicit_foreign_tear_off_near_the_dock_border_never_probes_the_window() {
    let mut fixture = Fixture::new();
    let drag = fixture.start_drag();
    fixture.move_over_foreign_blocker();
    let point = PhysicalPoint::new(root_bounds().max().x() + 1.0, 320.0).unwrap();
    let moved = fixture
        .input(
            NativePointerEvent::Moved,
            NativeDesktopPosition::Exact(point),
            NativePointerHover::Foreign,
            NativePointerOwner::Unknown,
        )
        .with_native_tear_off(fixture.work_area(), Some(drag));
    fixture.session.record_native_pointer(moved).unwrap();
    let frame = fixture
        .session
        .begin_native_host_frame(|query| {
            panic!("Foreign must remain a blocker at the dock border: {query:?}")
        })
        .unwrap();
    assert!(finish(frame).take_native_effects().is_empty());
    let preview = fixture.session.native_drag_tear_off_preview().unwrap();
    assert_eq!(preview.key, drag);
    assert!(preview.placement.is_some());
}

#[test]
fn group_projection_preserves_tab_order_and_selection_when_the_preview_clears() {
    let mut fixture = Fixture::new();
    let group = fixture
        .scene
        .group
        .expect("the tab group has a drag receiver");
    let press = fixture.press_at(group.center());
    let moved = fixture.outside(
        NativePointerEvent::Moved,
        NativePointerHover::OutsideAll,
        NativePointerOwner::Native(fixture.root.window()),
    );
    fixture
        .session
        .record_native_pointer_batch([press, moved])
        .unwrap();
    assert!(fixture.present_source().take_native_effects().is_empty());
    let preview = fixture.session.native_drag_tear_off_preview().unwrap();
    let key = preview.key;
    assert_eq!(preview.payload.items, [RETAINED, MOVED]);
    assert_eq!(preview.payload.selected_item, Some(MOVED));
    assert_eq!(
        preview.payload.tab_labels,
        [TabLabel::Item(RETAINED), TabLabel::Item(MOVED)]
    );
    assert_eq!(preview.payload.source_size.width(), root_bounds().width());
    assert!(preview.payload.subtree.unwrap().tabs().is_some());

    fixture.move_over_foreign_blocker();
    let preview = fixture.session.native_drag_tear_off_preview().unwrap();
    assert_eq!(preview.key, key);
    assert_eq!(preview.preview_kind, NativeDragPreviewKind::None);
    assert!(preview.placement.is_none());
    assert_eq!(preview.payload.items, [RETAINED, MOVED]);
    assert_eq!(
        fixture.session.native_drag_tear_off_status(key),
        NativeDragTearOffStatus::Active
    );
}

#[test]
fn changing_the_source_geometry_revokes_a_cross_window_release_before_presentation() {
    check_child_geometry_during_redock(&[
        ChildGeometryChange::ResizeClient,
        ChildGeometryChange::ResizePlacement,
    ]);
}

#[test]
fn translating_a_child_does_not_hide_other_source_authority_changes() {
    check_child_geometry_during_redock(&[
        ChildGeometryChange::TranslateAndScale,
        ChildGeometryChange::TranslateAndHide,
        ChildGeometryChange::TranslateWithStaleOuterBounds,
        ChildGeometryChange::TranslateWithUnknownInput,
    ]);
}

#[test]
fn translating_an_unconfirmed_source_revokes_its_presented_scene() {
    check_child_geometry_during_redock(&[ChildGeometryChange::TranslateBeforePassthrough]);
}

#[test]
fn translating_the_target_window_revokes_pending_child_redock() {
    check_child_geometry_during_redock(&[ChildGeometryChange::TranslateTarget]);
}

#[test]
fn moving_the_existing_child_keeps_native_and_root_feedback_until_redock() {
    check_child_geometry_during_redock(&[ChildGeometryChange::TranslateDuringDrag]);
}

#[test]
fn moving_the_existing_child_does_not_cancel_a_pending_redock() {
    check_child_geometry_during_redock(&[
        ChildGeometryChange::TranslateAfterRelease,
        ChildGeometryChange::TranslateAndRestoreInput,
    ]);
}

#[test]
fn docking_one_pane_from_a_live_child_activates_the_destination_and_reveals_the_pane() {
    use dockspace::runtime::native::NativeGlobalFocus;

    let child_surface = SurfaceId::new(2);
    let child_root = RootId::new(2);
    let sibling = ItemId::new(3);
    let layout = DockspaceLayout::new([
        DockspaceSurfaceLayout::new(
            HOST,
            DockspaceRootLayout::new(ROOT, DockspaceNode::central_tabs([RETAINED])),
        ),
        DockspaceSurfaceLayout::new(
            child_surface,
            DockspaceRootLayout::new(child_root, DockspaceNode::tabs([MOVED, sibling])),
        ),
    ])
    .unwrap();
    let capabilities = NativeHostCapabilities::none_supported()
        .with(NativeHostCapability::GlobalFocusObservation)
        .with(NativeHostCapability::WindowActivationControl);
    let mut fixture = Fixture::with_capabilities(layout, TabLabel::Item(RETAINED), capabilities);
    let session = &mut fixture.session;
    session
        .register_owned_native_child(child_surface, HostWindowToken::new(2), HOST)
        .unwrap();
    let child = *finish(frame(session, None))
        .native_bindings()
        .iter()
        .find(|binding| binding.surface() == child_surface)
        .unwrap();
    let child_bounds = PhysicalRect::new(800.0, 100.0, 640.0, 480.0).unwrap();
    session
        .report_managed_native_snapshot(
            [
                (fixture.root, window_facts(root_bounds())),
                (child, window_facts(child_bounds)),
            ],
            work_areas(),
        )
        .unwrap();
    session
        .report_native_global_focus(NativeGlobalFocus::Dock(child.window()))
        .unwrap();
    finish(frame(session, None));
    let (source, output) = paint_tab(
        frame(session, None),
        child,
        child_bounds,
        TabLabel::Item(MOVED),
    );
    session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();
    finish(frame(session, None));
    let (target, output) = paint_tab(
        frame(session, Some(source)),
        fixture.root,
        root_bounds(),
        TabLabel::Item(RETAINED),
    );
    session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();
    finish(frame(session, Some(source)));

    let desktop_point = |bounds: PhysicalRect, point: LogicalPoint, dy: f64| {
        PhysicalPoint::new(bounds.x() + point.x(), bounds.y() + point.y() + dy).unwrap()
    };
    let captured = NativePointerOwner::Native(child.window());
    let pointer = |event, position, hovered: NativeSurfaceBinding, capture| {
        NativePointerInput::new(
            POINTER,
            event,
            NativeDesktopPointerLocation::new(
                NativeDesktopPosition::Exact(position),
                NativePointerHover::Dock(hovered.window()),
                None,
            ),
            captured,
            capture,
        )
    };
    let primary = PointerButton::Primary;
    let tab = source.tab.center();
    session
        .record_native_pointer_batch([
            pointer(
                NativePointerEvent::ButtonPressed(primary),
                desktop_point(child_bounds, tab, 0.0),
                child,
                captured,
            ),
            pointer(
                NativePointerEvent::Moved,
                desktop_point(child_bounds, tab, 26.0),
                child,
                captured,
            ),
        ])
        .unwrap();
    let scenes = [source, target];
    let mut pressed = finish(frame_with_scenes(session, &scenes));
    assert!(pressed.take_native_effects().is_empty());
    assert_eq!(
        session.native_drag_tear_off_preview().unwrap().mode,
        TearOffMode::CreateNewWindow
    );
    let destination = desktop_point(root_bounds(), target.center.unwrap().center(), 0.0);
    session
        .record_native_pointer_batch([
            pointer(
                NativePointerEvent::Moved,
                destination,
                fixture.root,
                captured,
            ),
            pointer(
                NativePointerEvent::ButtonReleased(primary),
                destination,
                fixture.root,
                NativePointerOwner::None,
            ),
        ])
        .unwrap();
    let mut delivered = finish(frame_with_scenes(session, &scenes));
    assert!(delivered.workspace_changed());
    assert_eq!(session.view().item(MOVED).unwrap().surface(), HOST);
    assert_eq!(
        session.view().item(sibling).unwrap().surface(),
        child_surface
    );
    let [activate] = delivered.take_native_effects().try_into().unwrap();
    assert!(
        matches!(activate.operation(), NativeEffectOperation::RequestFocus { binding } if *binding == fixture.root)
    );
    let _ = activate.accepted();
    assert!(session.pane_focus_request(HOST).is_none());
    session
        .report_native_global_focus(NativeGlobalFocus::Dock(fixture.root.window()))
        .unwrap();
    finish(frame(session, None));
    assert_eq!(
        session.pane_focus_request(HOST).unwrap().item(),
        Some(MOVED)
    );
}

#[test]
fn splitter_after_cancelling_a_translated_child_drag_uses_the_current_origin() {
    let child_surface = SurfaceId::new(2);
    let child_root = RootId::new(2);
    let title = "Nested split";
    let layout = DockspaceLayout::new([
        DockspaceSurfaceLayout::new(
            HOST,
            DockspaceRootLayout::new(ROOT, DockspaceNode::central_tabs([RETAINED])),
        ),
        DockspaceSurfaceLayout::new(
            child_surface,
            DockspaceRootLayout::new(
                child_root,
                DockspaceNode::composed_tabs([DockspaceNode::equal_split(
                    DockspaceAxis::Horizontal,
                    [
                        DockspaceNode::pane(MOVED),
                        DockspaceNode::pane(ItemId::new(3)),
                    ],
                )
                .unwrap()
                .named(title)]),
            ),
        ),
    ])
    .unwrap();
    let mut fixture = Fixture::with_layout(layout, TabLabel::Item(RETAINED));
    let root = fixture.root;
    let session = &mut fixture.session;
    session
        .register_owned_native_child(child_surface, HostWindowToken::new(2), HOST)
        .unwrap();
    let child = *finish(frame(session, None))
        .native_bindings()
        .iter()
        .find(|binding| binding.surface() == child_surface)
        .unwrap();
    let original = PhysicalRect::new(800.0, 100.0, 640.0, 480.0).unwrap();
    let moved = PhysicalRect::new(900.0, 150.0, 640.0, 480.0).unwrap();
    let observe = |session: &mut DockspaceSession, facts| {
        session
            .report_managed_native_snapshot(
                [(root, window_facts(root_bounds())), (child, facts)],
                work_areas(),
            )
            .unwrap();
        finish(frame(session, None));
    };
    observe(session, window_facts(original));
    let (scene, output) = paint_tab(
        frame(session, None),
        child,
        original,
        TabLabel::Layout { title },
    );
    session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();
    finish(frame(session, None));

    let capture = NativePointerOwner::Native(child.window());
    let input = |event, point: PhysicalPoint, captured| {
        NativePointerInput::new(
            POINTER,
            event,
            NativeDesktopPointerLocation::new(
                NativeDesktopPosition::Exact(point),
                NativePointerHover::Dock(child.window()),
                None,
            ),
            capture,
            captured,
        )
    };
    let position = |bounds: PhysicalRect, local: LogicalPoint, dx| {
        PhysicalPoint::new(bounds.x() + local.x() + dx, bounds.y() + local.y()).unwrap()
    };
    let group = scene.group.unwrap().center();
    let primary = PointerButton::Primary;
    session
        .record_native_pointer_batch([
            input(
                NativePointerEvent::ButtonPressed(primary),
                position(original, group, 0.0),
                capture,
            ),
            input(
                NativePointerEvent::Moved,
                position(original, group, 20.0),
                capture,
            ),
        ])
        .unwrap();
    let [enable] = finish(frame(session, Some(scene)))
        .take_native_effects()
        .try_into()
        .unwrap();
    assert!(matches!(
        enable.operation(),
        NativeEffectOperation::SetPointerPassthrough { enabled: true, .. }
    ));
    let Some(NativeEffectAcknowledgement::Input(ack)) = enable.accepted() else {
        panic!("the whole child must pass through input during its drag");
    };
    let passthrough =
        |bounds, ack| window_facts(bounds).with_input(NativeWindowInputState::PassThrough, ack);
    observe(session, passthrough(original, Some(ack)));
    let outside = NativeDesktopPointerLocation::new(
        NativeDesktopPosition::Exact(PhysicalPoint::new(1700.0, 920.0).unwrap()),
        NativePointerHover::OutsideAll,
        session.native_work_area(HostWorkAreaToken::new(1)),
    );
    session
        .record_native_pointer(NativePointerInput::new(
            POINTER,
            NativePointerEvent::Moved,
            outside,
            capture,
            capture,
        ))
        .unwrap();
    finish(frame(session, Some(scene)));
    assert_eq!(
        session.native_drag_tear_off_preview().unwrap().mode,
        TearOffMode::MoveExistingWindow {
            binding: child.window()
        },
    );
    observe(session, passthrough(moved, None));

    let mut cancel_frame = frame(session, Some(scene));
    let escape = cancel_frame
        .paint_plan(child_surface)
        .unwrap()
        .unwrap()
        .prepare_gesture_cancel()
        .unwrap();
    cancel_frame.submit_surface_action(escape).unwrap();
    let [restore] = finish(cancel_frame)
        .take_native_effects()
        .try_into()
        .unwrap();
    assert!(matches!(
        restore.operation(),
        NativeEffectOperation::SetPointerPassthrough { enabled: false, .. }
    ));
    let Some(NativeEffectAcknowledgement::Input(ack)) = restore.accepted() else {
        panic!("Escape must restore the child's input");
    };
    observe(
        session,
        window_facts(moved).with_input(NativeWindowInputState::ReceivesInput, Some(ack)),
    );
    assert!(!session.has_active_gesture());
    assert!(session.presented_surface(child_surface).is_some());

    let splitter = scene.splitter.unwrap().center();
    session
        .record_native_pointer_batch([
            input(
                NativePointerEvent::ButtonReleased(primary),
                position(moved, group, 20.0),
                NativePointerOwner::None,
            ),
            input(
                NativePointerEvent::ButtonPressed(primary),
                position(moved, splitter, 0.0),
                capture,
            ),
            input(
                NativePointerEvent::Moved,
                position(moved, splitter, 1.0),
                capture,
            ),
            input(
                NativePointerEvent::ButtonReleased(primary),
                position(moved, splitter, 1.0),
                NativePointerOwner::None,
            ),
        ])
        .unwrap();
    assert!(finish(frame(session, Some(scene))).workspace_changed());
    let tabs = session
        .view()
        .root(child_root)
        .unwrap()
        .content()
        .unwrap()
        .tabs()
        .unwrap();
    let Some(DockspaceTabView::Layout(split)) = tabs.children().next() else {
        panic!("the child keeps its nested layout");
    };
    let left = split.split().unwrap().weights().next().unwrap();
    assert!(
        left > 0.5 && left < 0.51,
        "a one-pixel move produced weight {left}"
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChildGeometryChange {
    ResizeClient,
    ResizePlacement,
    TranslateAndScale,
    TranslateAndHide,
    TranslateWithStaleOuterBounds,
    TranslateWithUnknownInput,
    TranslateBeforePassthrough,
    TranslateTarget,
    TranslateAndRestoreInput,
    TranslateDuringDrag,
    TranslateAfterRelease,
}

fn check_child_geometry_during_redock(changes: &[ChildGeometryChange]) {
    use dockspace::runtime::pointer::{
        DockspaceManipulationCancelReason, DockspaceManipulationDelivery,
        DockspaceManipulationStatus,
    };

    for &change in changes {
        let mut fixture = Fixture::new();
        let drag = fixture.start_drag();
        let release = fixture.foreign_release(Some(drag));
        let effect = fixture.release_request(release);
        let (child, child_bounds) = requested_window(&effect);
        fixture.observe(
            child,
            child_bounds,
            NativeCreateReadiness::Created,
            Some(accept(effect)),
        );
        fixture.observe(child, child_bounds, NativeCreateReadiness::Prepared, None);
        let (source, output) = paint(
            &mut fixture.session,
            Some(fixture.scene),
            child,
            child_bounds,
        );
        fixture
            .session
            .report_surface_presentation(output, SurfacePresentationResult::Presented)
            .unwrap();
        assert_eq!(fixture.settle().native_admissions(), &[child]);
        let root = fixture.root;
        let session = &mut fixture.session;
        let (target, output) = paint_tab(
            frame(session, None),
            root,
            root_bounds(),
            TabLabel::Item(RETAINED),
        );
        session
            .report_surface_presentation(output, SurfacePresentationResult::Presented)
            .unwrap();
        finish(frame(session, None));

        let point = |scene: Scene, bounds: PhysicalRect| {
            let local = scene.tab.center();
            PhysicalPoint::new(bounds.x() + local.x(), bounds.y() + local.y()).unwrap()
        };
        let center = target.center.unwrap().center();
        let destination = PhysicalPoint::new(
            root_bounds().x() + center.x(),
            root_bounds().y() + center.y(),
        )
        .unwrap();
        let primary = PointerButton::Primary;
        let source_point = point(source, child_bounds);
        let moved_in_child = PhysicalPoint::new(source_point.x() + 20.0, source_point.y()).unwrap();
        let pointer = |event, position, hovered: NativeSurfaceBinding, capture| {
            NativePointerInput::new(
                POINTER,
                event,
                NativeDesktopPointerLocation::new(
                    NativeDesktopPosition::Exact(position),
                    NativePointerHover::Dock(hovered.window()),
                    None,
                ),
                NativePointerOwner::Native(child.window()),
                capture,
            )
        };
        let capture = NativePointerOwner::Native(child.window());
        session
            .record_native_pointer_batch([
                pointer(
                    NativePointerEvent::ButtonPressed(primary),
                    source_point,
                    child,
                    capture,
                ),
                pointer(NativePointerEvent::Moved, moved_in_child, child, capture),
            ])
            .unwrap();
        let [passthrough] = finish(frame_with_scenes(session, &[source, target]))
            .take_native_effects()
            .try_into()
            .unwrap();
        assert!(matches!(
            passthrough.operation(),
            NativeEffectOperation::SetPointerPassthrough { enabled: true, .. }
        ));
        let translate = |bounds: PhysicalRect, offset| {
            PhysicalRect::new(
                bounds.x() + offset,
                bounds.y() + offset,
                bounds.width(),
                bounds.height(),
            )
            .unwrap()
        };
        let child_facts =
            |bounds| window_facts(bounds).with_input(NativeWindowInputState::PassThrough, None);
        let observe_child = |session: &mut DockspaceSession, facts| {
            session
                .report_managed_native_snapshot(
                    [(root, window_facts(root_bounds())), (child, facts)],
                    work_areas(),
                )
                .unwrap();
            finish(frame(session, None))
        };
        if change == ChildGeometryChange::TranslateBeforePassthrough {
            observe_child(session, window_facts(translate(child_bounds, 50.0)));
            assert!(session.presented_surface(child.surface()).is_none());
            assert!(passthrough.accepted().is_some());
            continue;
        }
        let Some(NativeEffectAcknowledgement::Input(input)) = passthrough.accepted() else {
            panic!("the child must confirm passthrough before cross-window targeting");
        };
        session
            .report_managed_native_snapshot(
                [
                    (root, window_facts(root_bounds())),
                    (
                        child,
                        child_facts(child_bounds)
                            .with_input(NativeWindowInputState::PassThrough, Some(input)),
                    ),
                ],
                work_areas(),
            )
            .unwrap();
        finish(frame(session, None));
        let outside = NativePointerInput::new(
            POINTER,
            NativePointerEvent::Moved,
            NativeDesktopPointerLocation::new(
                NativeDesktopPosition::Exact(PhysicalPoint::new(1700.0, 920.0).unwrap()),
                NativePointerHover::OutsideAll,
                session.native_work_area(HostWorkAreaToken::new(1)),
            ),
            capture,
            capture,
        );
        session.record_native_pointer(outside).unwrap();
        assert!(
            finish(frame_with_scenes(session, &[source, target]))
                .take_native_effects()
                .is_empty()
        );
        let preview = session.native_drag_tear_off_preview().unwrap();
        assert_eq!(preview.preview_kind, NativeDragPreviewKind::Native);
        assert_eq!(
            preview.mode,
            TearOffMode::MoveExistingWindow {
                binding: child.window()
            }
        );
        assert_eq!(preview.payload.items, [MOVED]);
        let native_preview_placement = preview.placement;
        assert_eq!(session.native_window_bindings().count(), 2);
        if change == ChildGeometryChange::TranslateDuringDrag {
            observe_child(session, child_facts(translate(child_bounds, 50.0)));
            let preview = session.native_drag_tear_off_preview().unwrap();
            assert_eq!(preview.preview_kind, NativeDragPreviewKind::Native);
            assert_eq!(preview.placement, native_preview_placement);
            session
                .record_native_pointer(pointer(
                    NativePointerEvent::Moved,
                    destination,
                    root,
                    capture,
                ))
                .unwrap();
            finish(frame_with_scenes(session, &[source, target]));
            let preview = session.native_drag_tear_off_preview().unwrap();
            assert_eq!(preview.preview_kind, NativeDragPreviewKind::Dock);
            assert_eq!(preview.target_surface, HOST);

            observe_child(session, child_facts(translate(child_bounds, 75.0)));
            let preview = session.native_drag_tear_off_preview().unwrap();
            assert_eq!(preview.preview_kind, NativeDragPreviewKind::Dock);
            assert_eq!(preview.target_surface, HOST);
        }
        session
            .record_native_pointer_batch([
                pointer(NativePointerEvent::Moved, destination, root, capture),
                pointer(
                    NativePointerEvent::ButtonReleased(primary),
                    destination,
                    root,
                    NativePointerOwner::None,
                ),
            ])
            .unwrap();
        let version = session.version();
        let mut release = frame_with_scenes(session, &[source, target]);
        let receipt = release
            .paint_plan(HOST)
            .unwrap()
            .unwrap()
            .execute_surface_program(|_| Ok::<(), ()>(()))
            .unwrap();
        release.confirm_surface_painted(receipt).unwrap();
        let mut report = finish(release);
        let [pending] = report.manipulation_feedback() else {
            panic!(
                "release must wait for the target preview: {:?}",
                report.manipulation_feedback()
            );
        };
        assert!(
            matches!(pending.status(), DockspaceManipulationStatus::Pending(_)),
            "{pending:?} {:?}",
            report.inputs()
        );
        let manipulation = pending.manipulation_id();
        let [preview] = report.take_painted_outputs().try_into().unwrap();
        let artifact = preview.presentation_artifact();

        let moved_child = translate(child_bounds, 100.0);
        let observed = match change {
            ChildGeometryChange::ResizePlacement => {
                let inset = 48.0;
                let mut frame = frame(session, None);
                frame
                    .set_native_surface_placements(
                        child.window(),
                        &[NativeSurfacePlacement::new(
                            child.surface(),
                            LogicalSize::new(child_bounds.width(), child_bounds.height() - inset)
                                .unwrap(),
                            PhysicalPoint::new(0.0, inset).unwrap(),
                            ScaleFactor::new(1.0).unwrap(),
                            PhysicalRect::new(
                                0.0,
                                inset,
                                child_bounds.width(),
                                child_bounds.height() - inset,
                            )
                            .unwrap(),
                        )],
                    )
                    .unwrap();
                finish(frame)
            }
            ChildGeometryChange::ResizeClient => {
                let smaller = PhysicalRect::new(
                    child_bounds.x(),
                    child_bounds.y(),
                    child_bounds.width(),
                    child_bounds.height() - 48.0,
                )
                .unwrap();
                observe_child(session, child_facts(smaller))
            }
            ChildGeometryChange::TranslateAndScale => observe_child(
                session,
                child_facts(moved_child)
                    .with_presentation_scale_factor(ScaleFactor::new(2.0).unwrap()),
            ),
            ChildGeometryChange::TranslateAndHide => observe_child(
                session,
                child_facts(moved_child).with_presentation(NativeWindowPresentationState::Hidden),
            ),
            ChildGeometryChange::TranslateWithStaleOuterBounds => observe_child(
                session,
                child_facts(moved_child).with_outer_bounds(child_bounds),
            ),
            ChildGeometryChange::TranslateWithUnknownInput => {
                let scale = ScaleFactor::new(1.0).unwrap();
                observe_child(
                    session,
                    NativeWindowFacts::live()
                        .with_outer_bounds(moved_child)
                        .with_content_bounds(moved_child)
                        .with_native_scale_factor(scale)
                        .with_presentation_scale_factor(scale)
                        .with_presentation(NativeWindowPresentationState::Visible),
                )
            }
            ChildGeometryChange::TranslateAndRestoreInput => {
                let [restore] = report.take_native_effects().try_into().unwrap();
                assert!(matches!(
                    restore.operation(),
                    NativeEffectOperation::SetPointerPassthrough { binding, enabled: false }
                        if *binding == child
                ));
                let Some(NativeEffectAcknowledgement::Input(ack)) = restore.accepted() else {
                    panic!("the host must acknowledge the release's input restore");
                };
                let observed = observe_child(
                    session,
                    window_facts(moved_child)
                        .with_input(NativeWindowInputState::ReceivesInput, Some(ack)),
                );
                assert!(observed.manipulation_feedback().is_empty());
                observe_child(session, window_facts(translate(child_bounds, 150.0)))
            }
            ChildGeometryChange::TranslateDuringDrag
            | ChildGeometryChange::TranslateAfterRelease => {
                observe_child(session, child_facts(moved_child))
            }
            ChildGeometryChange::TranslateTarget => {
                session
                    .report_managed_native_snapshot(
                        [
                            (root, window_facts(translate(root_bounds(), 100.0))),
                            (child, child_facts(child_bounds)),
                        ],
                        work_areas(),
                    )
                    .unwrap();
                finish(frame(session, None))
            }
            ChildGeometryChange::TranslateBeforePassthrough => unreachable!(),
        };
        let changed_scene = if change == ChildGeometryChange::TranslateTarget {
            HOST
        } else {
            child.surface()
        };
        let translated = matches!(
            change,
            ChildGeometryChange::TranslateDuringDrag
                | ChildGeometryChange::TranslateAfterRelease
                | ChildGeometryChange::TranslateAndRestoreInput
        );
        assert_eq!(session.version(), version);
        assert_eq!(
            session.view().item(MOVED).unwrap().surface(),
            child.surface()
        );
        if translated {
            assert!(observed.manipulation_feedback().is_empty(), "{observed:?}");
        } else {
            assert!(
                session.presented_surface(changed_scene).is_none(),
                "{change:?}"
            );
        }
        session
            .report_surface_presentation(preview, SurfacePresentationResult::Presented)
            .unwrap();
        let late = finish(frame(session, None));
        assert!(
            late.surface_presentation_commits()
                .iter()
                .any(|commit| commit.settles(artifact))
        );
        assert!(!session.has_pending_presentation());
        if translated {
            let [delivered] = late.manipulation_feedback() else {
                panic!(
                    "the exact target output must complete the redock: {:?}",
                    late.manipulation_feedback()
                );
            };
            assert_eq!(delivered.manipulation_id(), manipulation);
            assert_eq!(
                delivered.status(),
                DockspaceManipulationStatus::Delivered(DockspaceManipulationDelivery::Dock)
            );
            assert_eq!(session.view().item(MOVED).unwrap().surface(), HOST);
            continue;
        }
        assert_eq!(
            session.view().item(MOVED).unwrap().surface(),
            child.surface(),
            "{change:?}"
        );
        assert_eq!(session.version(), version);
        assert!(late.manipulation_feedback().is_empty());
        let [cancelled] = observed.manipulation_feedback() else {
            panic!("the geometry change must publish one terminal cancellation");
        };
        assert_eq!(cancelled.manipulation_id(), manipulation);
        assert_eq!(
            cancelled.status(),
            DockspaceManipulationStatus::Cancelled(
                DockspaceManipulationCancelReason::SceneUnavailable
            )
        );
    }
}

#[test]
fn foreign_release_without_fresh_intent_cancels_even_after_an_authorized_move() {
    for authorize_move in [false, true] {
        let mut fixture = Fixture::new();
        let before = fixture.session.version();
        let drag = fixture.start_drag();
        if authorize_move {
            let moved = fixture
                .outside(
                    NativePointerEvent::Moved,
                    NativePointerHover::Foreign,
                    NativePointerOwner::Native(fixture.root.window()),
                )
                .with_native_tear_off(fixture.work_area(), Some(drag));
            fixture.session.record_native_pointer(moved).unwrap();
            assert!(fixture.present_source().take_native_effects().is_empty());
        }
        let release = fixture.outside(
            NativePointerEvent::ButtonReleased(PointerButton::Primary),
            NativePointerHover::Foreign,
            NativePointerOwner::None,
        );
        fixture.session.record_native_pointer(release).unwrap();
        let mut report = fixture.settle();
        assert!(report.take_native_effects().is_empty());
        assert!(!fixture.session.has_active_gesture());
        assert!(!fixture.session.has_pending_native_create());
        assert!(
            report
                .manipulation_feedback()
                .iter()
                .any(|feedback| matches!(
                    feedback.status(),
                    dockspace::runtime::pointer::DockspaceManipulationStatus::Cancelled(
                        dockspace::runtime::pointer::DockspaceManipulationCancelReason::OpaquePointerBlocker,
                    )
                ))
        );
        fixture.assert_source(before);
    }
}

#[test]
fn foreign_hover_over_a_dock_window_never_queries_the_covered_receiver() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let release = fixture
        .input(
            NativePointerEvent::ButtonReleased(PointerButton::Primary),
            NativeDesktopPosition::Exact(PhysicalPoint::new(420.0, 320.0).unwrap()),
            NativePointerHover::Foreign,
            NativePointerOwner::None,
        )
        .with_native_tear_off(fixture.work_area(), Some(drag));
    fixture.session.record_native_pointer(release).unwrap();
    let frame = fixture
        .session
        .begin_native_host_frame(|query| {
            panic!("Foreign must retain its point-scoped barrier over the source window: {query:?}")
        })
        .unwrap();
    let report = finish(frame);
    let effect = fixture.take_request(report, before);
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    fixture.assert_source(before);
    accept(effect);
}

#[test]
fn work_area_revoked_before_the_release_ordinal_cannot_authorize_foreign_placement() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let release = fixture.foreign_release(Some(drag));
    fixture
        .session
        .report_managed_native_snapshot(
            [(fixture.root, window_facts(root_bounds()))],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
    // Recording validates committed bindings; the reducer sees the earlier
    // revocation at this release's ordinal and must reject its old authority.
    fixture.session.record_native_pointer(release).unwrap();
    let mut report = fixture.settle();
    assert!(report.take_native_effects().is_empty());
    assert!(!fixture.session.has_pending_native_create());
    assert!(!fixture.session.has_pending_presentation());
    assert!(!fixture.session.has_active_gesture());
    fixture.assert_source(before);
}

#[test]
fn explicit_native_intent_cannot_bypass_an_in_application_window_blocker() {
    for hit in [
        NativeWindowHit::Blocked,
        NativeWindowHit::Unknown,
        NativeWindowHit::WindowBackground,
    ] {
        let mut fixture = Fixture::new();
        let before = fixture.session.version();
        let drag = fixture.start_drag();
        let release = fixture
            .input(
                NativePointerEvent::ButtonReleased(PointerButton::Primary),
                NativeDesktopPosition::Exact(PhysicalPoint::new(420.0, 320.0).unwrap()),
                NativePointerHover::Dock(fixture.root.window()),
                NativePointerOwner::None,
            )
            .with_native_tear_off(fixture.work_area(), Some(drag));
        fixture.session.record_native_pointer(release).unwrap();
        let frame = fixture
            .session
            .begin_native_host_frame(|query| match query {
                NativeReceiverQuery::WindowHit(_) => NativeReceiverAnswer::WindowHit(hit),
                NativeReceiverQuery::Surface(_) => {
                    panic!("an unresolved hit cannot select covered content")
                }
            })
            .unwrap();
        let mut report = finish(frame);
        assert!(report.take_native_effects().is_empty());
        assert!(!fixture.session.has_pending_native_create());
        assert!(!fixture.session.has_pending_presentation());
        assert!(!fixture.session.has_active_gesture());
        fixture.assert_source(before);
    }
}

#[test]
fn native_intent_does_not_promote_unknown_facts_or_foreign_capture() {
    for (position, hover, capture) in [
        (
            NativeDesktopPosition::Unknown,
            NativePointerHover::Foreign,
            NativePointerOwner::None,
        ),
        (
            NativeDesktopPosition::Exact(outside_point()),
            NativePointerHover::Unknown,
            NativePointerOwner::None,
        ),
        (
            NativeDesktopPosition::Exact(outside_point()),
            NativePointerHover::Foreign,
            NativePointerOwner::Foreign,
        ),
    ] {
        let mut fixture = Fixture::new();
        let before = fixture.session.version();
        let drag = fixture.start_drag();
        let release = fixture
            .input(
                NativePointerEvent::ButtonReleased(PointerButton::Primary),
                position,
                hover,
                capture,
            )
            .with_native_tear_off(fixture.work_area(), Some(drag));
        fixture.session.record_native_pointer(release).unwrap();
        let mut report = fixture.settle();
        assert!(
            report.take_native_effects().is_empty(),
            "{position:?}, {hover:?}, {capture:?}"
        );
        assert!(!fixture.session.has_pending_native_create());
        fixture.assert_source(before);
        assert!(
            fixture.present_source().take_native_effects().is_empty(),
            "{position:?}, {hover:?}, {capture:?}"
        );
        assert!(!fixture.session.has_pending_native_create());
        fixture.assert_source(before);
    }
}

#[test]
fn exact_source_delivery_preserves_tear_off_through_unknown_capture() {
    for hover in [NativePointerHover::OutsideAll, NativePointerHover::Foreign] {
        let mut fixture = Fixture::new();
        let drag = fixture.start_drag();
        let moved = fixture.outside(
            NativePointerEvent::Moved,
            hover,
            NativePointerOwner::Unknown,
        );
        let moved = if hover == NativePointerHover::Foreign {
            moved.with_native_tear_off(fixture.work_area(), Some(drag))
        } else {
            moved
        };
        fixture.session.record_native_pointer(moved).unwrap();
        assert!(fixture.present_source().take_native_effects().is_empty());
        assert!(fixture.scene.native_placement.is_some(), "{hover:?}");

        let release = fixture.outside(
            NativePointerEvent::ButtonReleased(PointerButton::Primary),
            hover,
            NativePointerOwner::Unknown,
        );
        let release = if hover == NativePointerHover::Foreign {
            release.with_native_tear_off(fixture.work_area(), Some(drag))
        } else {
            release
        };
        let effect = fixture.release_request(release);
        assert_eq!(requested_drag(effect.operation()), Some(drag));
        accept(effect);
    }
}

#[test]
fn native_tear_off_moves_selected_and_unselected_layout_tabs() {
    const SECOND_TAB: ItemId = ItemId::new(3);
    const RIGHT_PANE: ItemId = ItemId::new(4);
    let layout_tab = TabLabel::Layout {
        title: "Nested layout",
    };
    for selected in [false, true] {
        let nested = DockspaceNode::equal_split(
            DockspaceAxis::Horizontal,
            [
                DockspaceNode::tabs([MOVED, SECOND_TAB]),
                DockspaceNode::pane(RIGHT_PANE),
            ],
        )
        .unwrap()
        .named("Nested layout");
        let content = DockspaceNode::central_composed_tabs_with_selection(
            [DockspaceNode::pane(RETAINED), nested],
            Some(usize::from(selected)),
        )
        .unwrap();
        let mut fixture = Fixture::with_content(content, layout_tab);
        let drag = fixture.start_drag();
        let placement = fixture
            .scene
            .native_placement
            .unwrap_or_else(|| panic!("layout tab needs a native preview, selected={selected}"));
        assert_eq!(placement.size(), root_bounds().size());
        let preview = fixture.session.native_drag_tear_off_preview().unwrap();
        assert_eq!(preview.payload.items, [MOVED, SECOND_TAB, RIGHT_PANE]);
        assert_eq!(preview.payload.selected_item, Some(MOVED));
        assert_eq!(preview.payload.tab_labels, [layout_tab]);
        assert_eq!(preview.payload.source_size.width(), root_bounds().width());
        let split = preview.payload.subtree.unwrap().split().unwrap();
        assert_eq!(split.children().count(), 2);

        let release = fixture.outside(
            NativePointerEvent::ButtonReleased(PointerButton::Primary),
            NativePointerHover::OutsideAll,
            NativePointerOwner::None,
        );
        let effect = fixture.release_request(release);
        assert_eq!(requested_drag(effect.operation()), Some(drag));
        let (child, child_placement) = requested_window(&effect);
        assert_eq!(child_placement, placement);
        fixture.observe(
            child,
            placement,
            NativeCreateReadiness::Prepared,
            Some(accept(effect)),
        );
        assert_eq!(fixture.session.view().item(MOVED).unwrap().surface(), HOST);
        let (_, output) = paint(&mut fixture.session, Some(fixture.scene), child, placement);
        fixture
            .session
            .report_surface_presentation(output, SurfacePresentationResult::Presented)
            .unwrap();
        assert_eq!(fixture.settle().native_admissions(), &[child]);
        for item in [MOVED, SECOND_TAB, RIGHT_PANE] {
            assert_eq!(
                fixture.session.view().item(item).unwrap().surface(),
                child.surface()
            );
        }
        assert_eq!(
            fixture.session.view().item(RETAINED).unwrap().surface(),
            HOST
        );
    }
}

#[test]
fn missing_release_delivery_and_capture_cannot_authorize_native_placement() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let release = NativePointerInput::new(
        POINTER,
        NativePointerEvent::ButtonReleased(PointerButton::Primary),
        NativeDesktopPointerLocation::new(
            NativeDesktopPosition::Exact(outside_point()),
            NativePointerHover::Foreign,
            None,
        ),
        NativePointerOwner::Unknown,
        NativePointerOwner::Unknown,
    )
    .with_native_tear_off(fixture.work_area(), Some(drag));
    fixture.session.record_native_pointer(release).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert!(!fixture.session.has_pending_native_create());
    assert!(!fixture.session.has_pending_presentation());
    assert!(fixture.present_source().take_native_effects().is_empty());
    fixture.assert_source(before);
}

#[test]
fn atomic_press_move_release_correlates_the_original_drag_without_a_queried_token() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    assert!(fixture.session.native_drag_tear_off().is_none());
    let press = fixture.press();
    let moved = fixture
        .outside(
            NativePointerEvent::Moved,
            NativePointerHover::Foreign,
            NativePointerOwner::Native(fixture.root.window()),
        )
        .with_native_tear_off(fixture.work_area(), None);
    let release = fixture.foreign_release(None);
    fixture
        .session
        .record_native_pointer_batch([press, moved, release])
        .unwrap();
    assert!(fixture.session.native_drag_tear_off().is_none());
    let report = fixture.settle();
    let effect = fixture.take_request(report, before);
    let origin = requested_drag(effect.operation())
        .expect("the reduced drag supplies its original identity");
    let (child, placement) = requested_window(&effect);
    assert!(fixture.session.native_drag_tear_off().is_none());
    assert!(!fixture.session.has_active_gesture());
    let dispatch = effect.begin_dispatch();
    assert_eq!(requested_drag(dispatch.operation()), Some(origin));
    let request = dispatch.await_observation();
    assert_eq!(requested_drag(request.operation()), Some(origin));
    fixture.observe(
        child,
        placement,
        NativeCreateReadiness::Prepared,
        Some(accept(request)),
    );
    fixture.assert_source(before);
}

#[test]
fn local_to_desktop_handoff_preserves_foreign_native_intent_in_one_batch() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let coordinates = fixture
        .session
        .native_local_coordinates(fixture.root.window())
        .unwrap();
    let geometry = coordinates.geometry();
    let capture = |point| {
        coordinates
            .capture(
                fixture.root.window(),
                NativeLocalPointerFact::new(
                    point,
                    geometry.content_size(),
                    geometry.native_scale_factor(),
                ),
                geometry,
            )
            .unwrap()
    };
    let start = fixture.scene.tab.center();
    let press = NativePointerInput::new_local(
        POINTER,
        NativePointerEvent::ButtonPressed(PointerButton::Primary),
        NativeLocalPointerLocation::Exact(capture(
            PhysicalPoint::new(start.x(), start.y()).unwrap(),
        )),
        NativePointerOwner::Native(fixture.root.window()),
        NativePointerOwner::Native(fixture.root.window()),
    );
    let local_moved = NativePointerInput::new_local(
        POINTER,
        NativePointerEvent::Moved,
        NativeLocalPointerLocation::Exact(capture(
            PhysicalPoint::new(start.x() + 24.0, start.y()).unwrap(),
        )),
        NativePointerOwner::Native(fixture.root.window()),
        NativePointerOwner::Native(fixture.root.window()),
    );
    let point = outside_point();
    let handoff = NativePointerInput::new_handoff(
        POINTER,
        NativePointerEvent::Moved,
        NativeLocalToDesktopHandoff::new(
            capture(
                PhysicalPoint::new(point.x() - root_bounds().x(), point.y() - root_bounds().y())
                    .unwrap(),
            ),
            NativeDesktopPointerLocation::new(
                NativeDesktopPosition::Exact(point),
                NativePointerHover::Foreign,
                None,
            ),
        ),
        NativePointerOwner::Native(fixture.root.window()),
        NativePointerOwner::Native(fixture.root.window()),
    )
    .with_native_tear_off(fixture.work_area(), None);
    let release = fixture.foreign_release(None);
    fixture
        .session
        .record_native_pointer_batch([press, local_moved, handoff, release])
        .unwrap();
    let report = fixture.settle();
    let effect = fixture.take_request(report, before);
    assert!(requested_drag(effect.operation()).is_some());
    fixture.assert_source(before);
    accept(effect);
}

#[test]
fn a_cancelled_drag_token_cannot_authorize_a_new_drag_of_the_same_pointer() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let old = fixture.start_drag();
    let cancelled = fixture.outside(
        NativePointerEvent::StreamCancelled(PointerCancelReason::ExplicitPlatformCancellation),
        NativePointerHover::Foreign,
        NativePointerOwner::None,
    );
    fixture.session.record_native_pointer(cancelled).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert!(!fixture.session.has_active_gesture());
    assert!(fixture.session.native_drag_tear_off().is_none());
    assert!(fixture.present_source().take_native_effects().is_empty());
    let current = fixture.start_drag();
    assert_ne!(current, old);
    let release = fixture.foreign_release(Some(old));
    fixture.session.record_native_pointer(release).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert!(!fixture.session.has_active_gesture());
    assert!(!fixture.session.has_pending_native_create());
    fixture.assert_source(before);
    assert!(fixture.present_source().take_native_effects().is_empty());
    let fresh = fixture.start_drag();
    assert_ne!(fresh, current);
    let release = fixture.foreign_release(Some(fresh));
    let effect = fixture.release_request(release);
    assert_eq!(requested_drag(effect.operation()), Some(fresh));
    accept(effect);
    fixture.assert_source(before);
}

#[test]
fn discarded_release_candidate_retries_one_correlated_create() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let release = fixture.foreign_release(Some(drag));
    fixture.session.record_native_pointer(release).unwrap();
    {
        let mut candidate = frame(&mut fixture.session, Some(fixture.scene));
        candidate
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .unwrap();
    }
    assert!(fixture.session.has_pending_native_input());
    assert!(!fixture.session.has_pending_native_create());
    assert!(fixture.session.native_drag_tear_off().is_none());
    assert_eq!(
        fixture.session.native_drag_tear_off_preview().unwrap().key,
        drag
    );
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::Active
    );
    fixture.assert_source(before);
    let report = fixture.settle();
    let effect = fixture.take_request(report, before);
    let (child, placement) = requested_window(&effect);
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    assert!(fixture.session.has_pending_native_create());
    assert!(!fixture.session.has_active_gesture());
    fixture.assert_source(before);
    fixture.observe(
        child,
        placement,
        NativeCreateReadiness::Prepared,
        Some(accept(effect)),
    );
    fixture.assert_source(before);
}

#[test]
fn permanently_rejected_pointer_head_preserves_create_ownership_and_cannot_replay() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let release = fixture.foreign_release(Some(drag));
    let effect = fixture.release_request(release);
    let (child, _) = requested_window(&effect);
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    fixture.session.record_native_pointer(release).unwrap();
    for _ in 0..2 {
        let error = fixture
            .session
            .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
            .err()
            .expect("a duplicate raw release permanently contradicts the button journal");
        assert_eq!(
            error.kind(),
            dockspace::runtime::DockspaceErrorKind::HostProtocol
        );
        assert!(fixture.session.has_pending_native_input());
        assert!(fixture.session.has_pending_native_create());
        fixture.assert_source(before);
    }
    let result = effect
        .begin_dispatch()
        .indeterminate(dockspace::runtime::native::NativeIndeterminateReason::AcknowledgementLost);
    let mut reconstructed = Fixture::new();
    let failure = reconstructed
        .session
        .report_native_effect_result(result)
        .expect_err("a fresh session cannot take custody of an old affine terminal");
    let (_, result) = failure.into_parts();
    fixture.session.report_native_effect_result(result).unwrap();
    fixture
        .session
        .report_native_input_binding_retired(fixture.root)
        .unwrap();
    fixture
        .session
        .report_managed_native_snapshot(
            [
                (fixture.root, NativeWindowFacts::destroyed()),
                (child, NativeWindowFacts::destroyed()),
            ],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
    assert!(fixture.session.has_pending_native_input());
    assert!(fixture.session.has_pending_native_create());
    assert!(fixture.session.recognizes_native_binding(fixture.root));
    fixture.assert_source(before);
    assert!(
        fixture
            .session
            .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
            .is_err()
    );
    assert!(reconstructed.session.native_drag_tear_off().is_none());
    let fresh = reconstructed.start_drag();
    assert_ne!(fresh, drag);
    let release = reconstructed.foreign_release(Some(drag));
    let error = reconstructed
        .session
        .record_native_pointer(release)
        .expect_err("the failed generation's drag cannot name a new provider");
    assert_eq!(
        error.native_kind(),
        Some(dockspace::runtime::native::NativeHostErrorKind::InvalidFacts)
    );
    assert!(!reconstructed.session.has_pending_native_input());
    assert_eq!(reconstructed.session.native_drag_tear_off(), Some(fresh));
}

#[test]
fn cancelled_first_live_cannot_transfer_source_through_a_late_presented_output() {
    use dockspace::runtime::{
        DockspacePresentationTransitionResult,
        pointer::{DockspaceManipulationCancelReason, DockspaceManipulationStatus},
    };

    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    fixture.move_over_foreign_blocker();
    let release = fixture.foreign_release(Some(drag));
    fixture.session.record_native_pointer(release).unwrap();
    let release_report = fixture.settle();
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::PendingRelease
    );
    let [pending] = release_report.manipulation_feedback() else {
        panic!("the release must wait for the exact preview to be presented");
    };
    assert!(matches!(
        pending.status(),
        DockspaceManipulationStatus::Pending(_)
    ));
    let manipulation = pending.manipulation_id();
    let effect = fixture.take_request(release_report, before);
    let (child, placement) = requested_window(&effect);
    assert_eq!(requested_drag(effect.operation()), Some(drag));
    fixture.observe(
        child,
        placement,
        NativeCreateReadiness::Prepared,
        Some(accept(effect)),
    );
    let (_, output) = paint(&mut fixture.session, Some(fixture.scene), child, placement);
    fixture.assert_source(before);
    let mut cancellation = frame(&mut fixture.session, Some(fixture.scene));
    assert!(cancellation.cancel_next_native_create().unwrap());
    let mut cancelled = finish(cancellation);
    let [terminal] = cancelled.presentation_transitions() else {
        panic!("the accepted transfer terminates exactly once");
    };
    assert_eq!(
        terminal.result(),
        DockspacePresentationTransitionResult::Cancelled
    );
    let [feedback] = cancelled.manipulation_feedback() else {
        panic!("the transfer terminal must also finish its originating manipulation");
    };
    assert_eq!(feedback.manipulation_id(), manipulation);
    assert_eq!(
        feedback.status(),
        DockspaceManipulationStatus::Cancelled(
            DockspaceManipulationCancelReason::ExplicitCancellation
        )
    );
    let [close] = cancelled.take_native_effects().try_into().unwrap();
    assert!(
        matches!(close.operation(), NativeEffectOperation::CompensatingClose { binding } if *binding == child)
    );
    assert!(matches!(
        close.accepted(),
        Some(NativeEffectAcknowledgement::Close(_))
    ));
    assert!(!fixture.session.has_pending_native_create());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::Retired
    );
    fixture
        .session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();
    let mut late = fixture.settle();
    assert!(late.manipulation_feedback().is_empty());
    assert!(late.native_admissions().is_empty());
    assert!(late.take_native_effects().is_empty());
    fixture.assert_source(before);
}

#[test]
fn programmatic_creation_does_not_borrow_a_previous_pointer_drag_identity() {
    let mut fixture = Fixture::new();
    let before = fixture.session.version();
    let drag = fixture.start_drag();
    let cancelled = fixture.outside(
        NativePointerEvent::StreamCancelled(PointerCancelReason::ExplicitPlatformCancellation),
        NativePointerHover::Foreign,
        NativePointerOwner::None,
    );
    fixture.session.record_native_pointer(cancelled).unwrap();
    assert!(fixture.settle().take_native_effects().is_empty());
    assert!(fixture.present_source().take_native_effects().is_empty());
    let placement = PhysicalRect::new(900.0, 120.0, 420.0, 320.0).unwrap();
    let action = fixture.session.prepare_move_to_new_window(
        DockMoveSource::Item(MOVED),
        NativeWindowPlacement::new(placement),
    );
    let mut command = frame(&mut fixture.session, Some(fixture.scene));
    command.submit_prepared_action(action).unwrap();
    let mut report = finish(command);
    let [effect] = report.take_native_effects().try_into().unwrap();
    let (_, requested) = requested_window(&effect);
    assert_eq!(requested, placement);
    assert_ne!(requested_drag(effect.operation()), Some(drag));
    assert_eq!(requested_drag(effect.operation()), None);
    assert!(fixture.session.has_pending_native_create());
    assert_eq!(
        fixture.session.native_drag_tear_off_status(drag),
        NativeDragTearOffStatus::Retired
    );
    let dispatch = effect.begin_dispatch();
    assert_eq!(requested_drag(dispatch.operation()), None);
    accept(dispatch.await_observation());
    fixture.assert_source(before);
}

#[test]
fn failed_native_transfer_feedback_precedes_a_later_cancel_in_split_and_joined_frames() {
    use dockspace::runtime::{
        DockspacePresentationTransitionResult,
        pointer::{
            DockspaceManipulationCancelReason, DockspaceManipulationRejection,
            DockspaceManipulationStatus,
        },
    };

    for (split, rollback, cancellation, reason) in
        [(false, false), (false, true), (true, false), (true, true)]
            .into_iter()
            .flat_map(|(split, rollback)| {
                [
                    (
                        PointerCancelReason::ExplicitCancellation,
                        DockspaceManipulationCancelReason::ExplicitCancellation,
                    ),
                    (
                        PointerCancelReason::ExplicitPlatformCancellation,
                        DockspaceManipulationCancelReason::PointerStreamCancelled,
                    ),
                ]
                .into_iter()
                .map(move |(cancellation, reason)| (split, rollback, cancellation, reason))
            })
    {
        let expected = [
            DockspaceManipulationStatus::Rejected(
                DockspaceManipulationRejection::PresentationUnavailable,
            ),
            DockspaceManipulationStatus::Cancelled(reason),
        ];
        let mut fixture = Fixture::new();
        let before = fixture.session.version();
        let drag = fixture.start_drag();
        fixture.move_over_foreign_blocker();
        let release = fixture.foreign_release(Some(drag));
        fixture.session.record_native_pointer(release).unwrap();
        let report = fixture.settle();
        let [pending] = report.manipulation_feedback() else {
            panic!("the first release must retain its original manipulation identity");
        };
        let original = pending.manipulation_id();
        assert!(pending.matches_native_drag(drag));
        let effect = fixture.take_request(report, before);
        let (child, placement) = requested_window(&effect);
        let acknowledgement = accept(effect);
        fixture
            .session
            .report_managed_native_snapshot(
                [
                    (fixture.root, window_facts(root_bounds())),
                    (
                        child,
                        window_facts(placement).with_create_readiness(
                            NativeCreateReadiness::Failed,
                            Some(acknowledgement),
                        ),
                    ),
                ],
                work_areas(),
            )
            .unwrap();

        let mut feedback = Vec::new();
        let mut transitions = Vec::new();
        let mut effects = Vec::new();
        if split {
            let mut report = fixture.settle();
            feedback.extend_from_slice(report.manipulation_feedback());
            transitions.extend_from_slice(report.presentation_transitions());
            effects.extend(report.take_native_effects());
        }
        let press = fixture.press();
        let moved = fixture.outside(
            NativePointerEvent::Moved,
            NativePointerHover::OutsideAll,
            NativePointerOwner::Native(fixture.root.window()),
        );
        let cancelled = fixture.outside(
            NativePointerEvent::StreamCancelled(cancellation),
            NativePointerHover::Foreign,
            NativePointerOwner::None,
        );
        fixture
            .session
            .record_native_pointer_batch([press, moved, cancelled])
            .unwrap();
        if rollback {
            let mut candidate = frame(&mut fixture.session, Some(fixture.scene));
            candidate
                .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
                .unwrap();
            drop(candidate);
            assert_eq!(fixture.session.has_pending_native_create(), !split);
            fixture.assert_source(before);
        }
        let mut report = fixture.settle();
        feedback.extend_from_slice(report.manipulation_feedback());
        transitions.extend_from_slice(report.presentation_transitions());
        effects.extend(report.take_native_effects());
        assert_eq!(
            feedback
                .iter()
                .map(|item| item.status())
                .collect::<Vec<_>>(),
            expected,
            "the terminal order must follow native ingress, split={split}, rollback={rollback}, reason={reason:?}",
        );
        assert_eq!(feedback[0].manipulation_id(), original);
        assert_ne!(feedback[1].manipulation_id(), original);
        assert!(feedback[0].matches_native_drag(drag));
        assert!(!feedback[1].matches_native_drag(drag));
        let [terminal] = transitions.as_slice() else {
            panic!("only the original accepted create can publish a presentation terminal");
        };
        assert_eq!(terminal.target_surface(), child.surface());
        assert_eq!(
            terminal.result(),
            DockspacePresentationTransitionResult::TargetNotPresented
        );
        assert!(report.native_admissions().is_empty());
        let [compensation] = effects.try_into().unwrap();
        assert!(
            matches!(compensation.operation(), NativeEffectOperation::CompensatingClose { binding } if *binding == child)
        );
        let Some(NativeEffectAcknowledgement::Close(destroyed)) = compensation.accepted() else {
            panic!("the original failed create retains exactly one destruction acknowledgement");
        };
        fixture
            .session
            .report_managed_native_snapshot(
                [
                    (fixture.root, window_facts(root_bounds())),
                    (child, NativeWindowFacts::destroyed_after(destroyed)),
                ],
                work_areas(),
            )
            .unwrap();
        let mut settled = fixture.settle();
        assert!(settled.manipulation_feedback().is_empty());
        assert!(settled.presentation_transitions().is_empty());
        assert!(settled.take_native_effects().is_empty());
        assert!(!fixture.session.has_pending_native_create());
        fixture.assert_source(before);
    }
}
