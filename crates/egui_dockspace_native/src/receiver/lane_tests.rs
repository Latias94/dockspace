//! Real completed-pass hits keep independently occluded click and drag lanes coherent.

use dockspace::geometry::{LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect, ScaleFactor};
use dockspace::model::{
    DockspaceAxis, DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout,
    RootId,
};
use dockspace::runtime::{
    DockspaceSession,
    native::{
        HostWindowToken, NativeDesktopPointerLocation, NativeDesktopPosition, NativePointerEvent,
        NativePointerHover, NativePointerInput, NativePointerOwner, NativePointerRoster,
        NativeWindowFacts, NativeWindowInputState, NativeWindowPresentationState,
        NativeWorkAreaRoster,
    },
    paint::{
        DockspaceReceiverRole, SurfacePaintProgramOperation, SurfacePaintProgramStep,
        SurfaceUnavailableReason, UniformSurfaceMetrics,
    },
    pointer::{
        DockspaceManipulationDelivery, DockspaceManipulationStatus, PointerButton, PointerId,
    },
};
use egui_dockspace::{DockInputConfig, DockStyle};

use super::test_support::{present_completed_output, run_pass};
use super::tests::TestPanes;
use super::*;
use crate::host_frame::paint_surface;

const SURFACE: SurfaceId = SurfaceId::new(1);

struct SplitterFixture {
    session: DockspaceSession,
    binding: NativeSurfaceBinding,
    context: egui::Context,
    store: NativeReceiverStore,
    zoom: f32,
    equalize: bool,
}

impl SplitterFixture {
    fn new(axis: DockspaceAxis, zoom: f32, equalize: bool) -> Self {
        let node = DockspaceNode::equal_split(
            axis,
            [
                DockspaceNode::central_tabs([ItemId::new(1)]),
                DockspaceNode::tabs([ItemId::new(2)]),
            ],
        )
        .unwrap();
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(RootId::new(1), node),
        )])
        .unwrap();
        let mut session = DockspaceSession::from_layout_with_presentation_config(
            layout,
            Default::default(),
            egui_dockspace::DockStyle::default()
                .presentation_config()
                .unwrap(),
        )
        .unwrap();
        session
            .enable_managed_native_host(NativePointerRoster::Exact(Vec::new()))
            .unwrap();
        session
            .configure_managed_native_capabilities(super::test_support::managed_capabilities())
            .unwrap();
        session
            .register_native_root(SURFACE, HostWindowToken::new(1))
            .unwrap();
        let binding = idle(&mut session).native_bindings()[0];
        let bounds = PhysicalRect::new(0.0, 0.0, 800.0, 600.0).unwrap();
        session
            .report_managed_native_snapshot(
                [(
                    binding,
                    NativeWindowFacts::live()
                        .with_content_bounds(bounds)
                        .with_outer_bounds(bounds)
                        .with_native_scale_factor(ScaleFactor::new(1.0).unwrap())
                        .with_presentation_scale_factor(ScaleFactor::new(f64::from(zoom)).unwrap())
                        .with_input(NativeWindowInputState::ReceivesInput, None)
                        .with_presentation(NativeWindowPresentationState::Visible),
                )],
                NativeWorkAreaRoster::Unknown,
            )
            .unwrap();
        idle(&mut session);
        let context = egui::Context::default();
        context.options_mut(|options| options.zoom_factor = zoom);
        Self {
            session,
            binding,
            context,
            store: NativeReceiverStore::default(),
            zoom,
            equalize,
        }
    }

    fn publish(&mut self) -> (LogicalRect, LogicalRect) {
        let screen =
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0) / self.zoom);
        let mut frame = self
            .session
            .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
            .unwrap();
        frame
            .measure_surface(
                SURFACE,
                UniformSurfaceMetrics::new(
                    LogicalRect::new(
                        0.0,
                        0.0,
                        f64::from(screen.width()),
                        f64::from(screen.height()),
                    )
                    .unwrap(),
                    LogicalSize::new(32.0, 24.0).unwrap(),
                    80.0,
                )
                .unwrap(),
            )
            .unwrap();
        let mut splitter = None;
        frame
            .paint_plan(SURFACE)
            .unwrap()
            .unwrap()
            .visit_surface_program(|step| {
                if let SurfacePaintProgramStep::Operation {
                    operation: SurfacePaintProgramOperation::Splitter(record),
                    ..
                } = step
                {
                    assert!(record.operable());
                    assert!(
                        splitter
                            .replace((record.hit_bounds(), record.draw_bounds()))
                            .is_none()
                    );
                }
                Ok::<_, ()>(())
            })
            .unwrap();
        let input = DockInputConfig {
            splitter_double_click: self
                .equalize
                .then_some(egui_dockspace::SplitterDoubleClick::Equalize),
            ..Default::default()
        };
        let (full_output, mut paint) = run_pass(
            &self.context,
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                paint_surface(
                    &mut frame,
                    egui::Id::unique("native-splitter-lanes"),
                    SURFACE,
                    ui,
                    &mut TestPanes,
                    &DockStyle::default(),
                    &input,
                )
                .unwrap()
            },
        );
        assert!(paint.confirm_into(&mut frame).unwrap());
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .unwrap();
        let output = frame
            .commit()
            .unwrap()
            .take_painted_outputs()
            .pop()
            .unwrap();
        present_completed_output(
            &mut self.store,
            &mut self.session,
            &self.context,
            full_output,
            self.binding,
            output,
            &paint,
        );
        assert_eq!(self.store.presented[&SURFACE].len(), 1);
        splitter.unwrap()
    }

    fn pointer(
        &mut self,
        point: LogicalPoint,
        event: NativePointerEvent,
        trace: &str,
    ) -> (
        dockspace::runtime::HostFrameReport,
        [Option<NativeReceiverAnswer>; 2],
    ) {
        let physical = PhysicalPoint::new(
            point.x() * f64::from(self.zoom),
            point.y() * f64::from(self.zoom),
        )
        .unwrap();
        self.session
            .record_native_pointer(NativePointerInput::new(
                PointerId::new(1),
                event,
                NativeDesktopPointerLocation::new(
                    NativeDesktopPosition::Exact(physical),
                    NativePointerHover::Dock(self.binding.window()),
                    None,
                ),
                NativePointerOwner::Native(self.binding.window()),
                NativePointerOwner::Native(self.binding.window()),
            ))
            .unwrap();
        let mut answers = [None; 2];
        let mut frame = self
            .session
            .begin_native_host_frame(|query| {
                let answer = self.store.resolve(query);
                if let NativeReceiverQuery::Surface(query) = query {
                    match query.purpose() {
                        NativeReceiverPurpose::ClickDelivery => answers[0] = Some(answer),
                        NativeReceiverPurpose::DragDelivery => answers[1] = Some(answer),
                        _ => {}
                    }
                }
                answer
            })
            .unwrap_or_else(|error| {
                panic!("{trace}, point={point:?}, event={event:?}, answers={answers:?}: {error:?}")
            });
        frame
            .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
            .unwrap();
        (frame.commit().unwrap(), answers)
    }
}

fn idle(session: &mut DockspaceSession) -> dockspace::runtime::HostFrameReport {
    let mut frame = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap()
}

#[test]
fn real_splitter_hit_padding_keeps_click_occlusion_separate_from_resize_delivery() {
    for axis in [DockspaceAxis::Horizontal, DockspaceAxis::Vertical] {
        for zoom in [1.0_f32, 1.2] {
            for side in [0.25, 0.75] {
                for equalize in [false, true] {
                    let trace = format!(
                        "splitter-padding axis={axis:?}, zoom={zoom}, side={side}, equalize={equalize}"
                    );
                    let mut fixture = SplitterFixture::new(axis, zoom, equalize);
                    let (hit, draw) = fixture.publish();
                    let point = match axis {
                        DockspaceAxis::Horizontal => LogicalPoint::new(
                            hit.x() + hit.width() * side,
                            hit.y() + hit.height() * 0.75,
                        )
                        .unwrap(),
                        DockspaceAxis::Vertical => {
                            LogicalPoint::new(hit.x() + 40.0, hit.y() + hit.height() * side)
                                .unwrap()
                        }
                    };
                    assert!(
                        hit.contains(point) && !draw.contains(point),
                        "{trace}: {hit:?}, {draw:?}, {point:?}"
                    );
                    let before_version = fixture.session.version();
                    let (_, answers) = fixture.pointer(
                        point,
                        NativePointerEvent::ButtonPressed(PointerButton::Primary),
                        &trace,
                    );
                    assert!(
                        matches!(answers[0], Some(NativeReceiverAnswer::Blocked(_))),
                        "{trace}: the splitter widget occludes the underlying pane's click lane: {answers:?}"
                    );
                    assert!(
                        matches!(answers[1], Some(NativeReceiverAnswer::Dock(receiver)) if receiver.descriptor().role() == DockspaceReceiverRole::Splitter),
                        "{trace}: {answers:?}"
                    );
                    assert!(fixture.session.has_active_gesture(), "{trace}");
                    let moved = match axis {
                        DockspaceAxis::Horizontal => {
                            LogicalPoint::new(point.x() + 24.0, point.y()).unwrap()
                        }
                        DockspaceAxis::Vertical => {
                            LogicalPoint::new(point.x(), point.y() + 24.0).unwrap()
                        }
                    };
                    fixture.pointer(moved, NativePointerEvent::Moved, &trace);
                    let (released, _) = fixture.pointer(
                        moved,
                        NativePointerEvent::ButtonReleased(PointerButton::Primary),
                        &trace,
                    );
                    assert!(released.workspace_changed(), "{trace}: {released:?}");
                    assert!(
                        released
                            .manipulation_feedback()
                            .iter()
                            .any(|feedback| feedback.status()
                                == DockspaceManipulationStatus::Delivered(
                                    DockspaceManipulationDelivery::SplitterResize
                                )),
                        "{trace}: {released:?}"
                    );
                    assert!(!fixture.session.has_active_gesture(), "{trace}");
                    assert!(!fixture.session.has_pending_presentation(), "{trace}");
                    assert_ne!(fixture.session.version(), before_version, "{trace}");
                    let view = fixture.session.view();
                    let split = view
                        .root(RootId::new(1))
                        .unwrap()
                        .content()
                        .unwrap()
                        .split()
                        .unwrap();
                    let items = split
                        .children()
                        .flat_map(|child| child.tabs().unwrap().items())
                        .collect::<Vec<_>>();
                    assert_eq!(items, [ItemId::new(1), ItemId::new(2)], "{trace}");
                    let (_, moved_draw) = fixture.publish();
                    assert_ne!(
                        draw, moved_draw,
                        "{trace}: the resize must actually move the divider"
                    );
                }
            }
        }
    }
}

#[test]
fn scroll_area_pane_clears_native_hover_over_text_and_empty_space_while_undeclared_buttons_block() {
    struct ConsolePane {
        include_undeclared_button: bool,
        button_center: Option<egui::Pos2>,
    }
    impl egui_dockspace::PaneView for ConsolePane {
        fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
            Some(
                if item == ItemId::new(1) {
                    "Document"
                } else {
                    "Console"
                }
                .into(),
            )
        }
        fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> egui_dockspace::PaneResponse {
            if item != ItemId::new(2) {
                return egui_dockspace::PaneResponse::default();
            }
            let mut content = egui_dockspace::PaneResponse::default();
            let description = ui.label("Live workspace log (scroll to inspect earlier entries):");
            content = content.with_content(&description);
            let mut inner_ids = Vec::new();
            let log = egui::ScrollArea::vertical()
                .id_salt(("native-editor-log", item.get()))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    inner_ids.push(ui.unique_id());
                    if self.include_undeclared_button {
                        let button = ui.button("Undeclared button");
                        self.button_center = Some(button.rect.center());
                    }
                    let messages = [
                        "[INFO ] Native host ready · Root surface presented",
                        "[SCENE] Loaded scenes/main.scene (3 entities)",
                        "[DOCK ] Floating Inspector group ready for native tear-off",
                        "[GPU  ] Frame pacing steady at 60 FPS (8.8 ms)",
                    ];
                    for line in 0..128 {
                        let entry = ui.monospace(format!(
                            "10:42:{:02} {}",
                            line % 60,
                            messages[line % messages.len()]
                        ));
                        inner_ids.push(entry.id);
                    }
                });
            content
                .with_scroll_area(ui, &log)
                .with_content_ids(inner_ids)
        }
    }

    let node = DockspaceNode::split(
        DockspaceAxis::Vertical,
        [
            (DockspaceNode::central_tabs([ItemId::new(1)]), 0.74),
            (DockspaceNode::tabs([ItemId::new(2)]), 0.26),
        ],
    )
    .unwrap();
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(RootId::new(1), node),
    )])
    .unwrap();
    let mut session = DockspaceSession::from_layout_with_presentation_config(
        layout,
        Default::default(),
        DockStyle::default().presentation_config().unwrap(),
    )
    .unwrap();
    session
        .enable_managed_native_host(NativePointerRoster::Exact(Vec::new()))
        .unwrap();
    session
        .configure_managed_native_capabilities(super::test_support::local_capabilities())
        .unwrap();
    session
        .register_native_root(SURFACE, HostWindowToken::new(1))
        .unwrap();
    let binding = idle(&mut session).native_bindings()[0];
    let bounds = PhysicalRect::new(0.0, 0.0, 1280.0, 820.0).unwrap();
    session
        .report_managed_native_snapshot(
            [(
                binding,
                NativeWindowFacts::live()
                    .with_content_bounds(bounds)
                    .with_outer_bounds(bounds)
                    .with_native_scale_factor(ScaleFactor::new(1.0).unwrap())
                    .with_presentation_scale_factor(ScaleFactor::new(1.0).unwrap())
                    .with_input(NativeWindowInputState::ReceivesInput, None)
                    .with_presentation(NativeWindowPresentationState::Visible),
            )],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
    idle(&mut session);
    let context = egui::Context::default();
    let mut store = NativeReceiverStore::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 820.0));
    let mut panes = ConsolePane {
        include_undeclared_button: true,
        button_center: None,
    };
    for _ in 0..3 {
        let mut frame = session
            .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
            .unwrap();
        frame
            .measure_surface(
                SURFACE,
                UniformSurfaceMetrics::new(
                    LogicalRect::new(0.0, 0.0, 1280.0, 820.0).unwrap(),
                    LogicalSize::new(32.0, 24.0).unwrap(),
                    80.0,
                )
                .unwrap(),
            )
            .unwrap();
        let (full_output, mut paint) = run_pass(
            &context,
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                paint_surface(
                    &mut frame,
                    egui::Id::unique("scroll-area-hover-clearance"),
                    SURFACE,
                    ui,
                    &mut panes,
                    &DockStyle::default(),
                    &DockInputConfig::default(),
                )
                .unwrap()
            },
        );
        assert!(paint.confirm_into(&mut frame).unwrap());
        let output = frame
            .commit()
            .unwrap()
            .take_painted_outputs()
            .pop()
            .unwrap();
        present_completed_output(
            &mut store,
            &mut session,
            &context,
            full_output,
            binding,
            output,
            &paint,
        );
    }

    let entry = &store.presented[&SURFACE][0];
    // Both empty auto_shrink=false area and scroll-area log content clear hover.
    for pt in [egui::pos2(768.0, 729.0), egui::pos2(400.0, 729.0)] {
        let hit = entry.hit_authority.hit_test(pt).unwrap();
        assert!(
            hit.contains_pointer()
                .is_some_and(|id| entry.has_hit_identity(id)),
            "pt={pt:?} contains_pointer must be recognized: {hit:?}"
        );
        for lane in [hit.click(), hit.drag()].into_iter().flatten() {
            assert!(
                entry.has_hit_identity(lane),
                "pt={pt:?} active lane must be recognized: {lane:?}"
            );
        }
    }
    // An undeclared interactive button inside the ScrollArea still blocks via its click lane.
    let button_pt = panes.button_center.expect("button painted");
    let hit = entry.hit_authority.hit_test(button_pt).unwrap();
    assert!(
        hit.click().is_some_and(|id| !entry.has_hit_identity(id)),
        "undeclared button inside ScrollArea must still block click/hover lanes: {hit:?}"
    );
}

#[test]
fn empty_central_placeholder_declared_content_clears_native_hover_while_undeclared_blocks() {
    struct PlaceholderPanes {
        declared_center: Option<egui::Pos2>,
        undeclared_center: Option<egui::Pos2>,
    }

    impl egui_dockspace::PaneView for PlaceholderPanes {
        fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
            Some(format!("Pane {}", item.get()).into())
        }

        fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> egui_dockspace::PaneResponse {
            egui_dockspace::PaneResponse::from(&ui.label(format!("Pane {}", item.get())))
        }

        fn empty_central_ui(
            &mut self,
            _root: RootId,
            ui: &mut egui::Ui,
        ) -> egui_dockspace::PaneResponse {
            let declared = ui.button("New File");
            self.declared_center = Some(declared.rect.center());
            let undeclared = ui.button("Undeclared Overlay");
            self.undeclared_center = Some(undeclared.rect.center());
            egui_dockspace::PaneResponse::from(&declared)
        }
    }

    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(RootId::new(1), DockspaceNode::central_tabs([])),
    )])
    .unwrap();
    let style = DockStyle::default();
    let mut session = DockspaceSession::from_layout_with_presentation_config(
        layout,
        Default::default(),
        style.presentation_config().unwrap(),
    )
    .unwrap();
    session
        .enable_managed_native_host(NativePointerRoster::Exact(Vec::new()))
        .unwrap();
    session
        .configure_managed_native_capabilities(super::test_support::local_capabilities())
        .unwrap();
    session
        .register_native_root(SURFACE, HostWindowToken::new(1))
        .unwrap();
    let binding = idle(&mut session).native_bindings()[0];
    let bounds = PhysicalRect::new(0.0, 0.0, 640.0, 400.0).unwrap();
    session
        .report_managed_native_snapshot(
            [(
                binding,
                NativeWindowFacts::live()
                    .with_content_bounds(bounds)
                    .with_outer_bounds(bounds)
                    .with_native_scale_factor(ScaleFactor::new(1.0).unwrap())
                    .with_presentation_scale_factor(ScaleFactor::new(1.0).unwrap())
                    .with_input(NativeWindowInputState::ReceivesInput, None)
                    .with_presentation(NativeWindowPresentationState::Visible),
            )],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
    idle(&mut session);
    let mut store = NativeReceiverStore::default();
    let context = egui::Context::default();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 400.0));
    let mut panes = PlaceholderPanes {
        declared_center: None,
        undeclared_center: None,
    };
    for _ in 0..3 {
        let mut frame = session
            .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
            .unwrap();
        frame
            .measure_surface(
                SURFACE,
                UniformSurfaceMetrics::new(
                    LogicalRect::new(0.0, 0.0, 640.0, 400.0).unwrap(),
                    LogicalSize::new(32.0, 24.0).unwrap(),
                    80.0,
                )
                .unwrap(),
            )
            .unwrap();
        let (full_output, mut paint) = run_pass(
            &context,
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                paint_surface(
                    &mut frame,
                    egui::Id::unique("empty-central-hover-clearance"),
                    SURFACE,
                    ui,
                    &mut panes,
                    &style,
                    &DockInputConfig::default(),
                )
                .unwrap()
            },
        );
        assert!(paint.confirm_into(&mut frame).unwrap());
        let output = frame
            .commit()
            .unwrap()
            .take_painted_outputs()
            .pop()
            .unwrap();
        present_completed_output(
            &mut store,
            &mut session,
            &context,
            full_output,
            binding,
            output,
            &paint,
        );
    }

    let entry = &store.presented[&SURFACE][0];
    let declared_pt = panes.declared_center.expect("declared button painted");
    let declared_hit = entry.hit_authority.hit_test(declared_pt).unwrap();
    assert!(
        declared_hit
            .contains_pointer()
            .is_some_and(|id| entry.has_hit_identity(id)),
        "declared empty-central button must clear native hover: {declared_hit:?}"
    );
    let background_hit = entry
        .hit_authority
        .hit_test(egui::pos2(500.0, 300.0))
        .unwrap();
    assert!(
        background_hit
            .contains_pointer()
            .is_some_and(|id| entry.has_hit_identity(id)),
        "empty-central background must clear native hover: {background_hit:?}"
    );
    let undeclared_pt = panes.undeclared_center.expect("undeclared button painted");
    let undeclared_hit = entry.hit_authority.hit_test(undeclared_pt).unwrap();
    assert!(
        undeclared_hit
            .click()
            .is_some_and(|id| !entry.has_hit_identity(id)),
        "undeclared empty-central button must still block fail-closed: {undeclared_hit:?}"
    );
}
