use std::time::Duration;

use dockspace::{
    close::{CloseDecision, CloseRequestId, DeferredCloseDecision, DeferredCloseToken},
    geometry::{LogicalSize, PhysicalPoint, PhysicalRect, ScaleFactor},
    model::{
        DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, ItemId, RootId,
    },
    policy::{CloseCapability, DockPolicy},
    runtime::{
        DockspaceSession, HostInputOutcome,
        close::DockspaceCloseResolution,
        native::{
            HostWindowToken, NativeCloseState, NativeEffectAcknowledgement, NativeHostCapabilities,
            NativeHostCapability, NativeSurfaceCloseAction, NativeWindowFacts,
            NativeWindowInputState, NativeWindowPresentationState, NativeWorkAreaRoster,
        },
    },
};
use egui::{Color32, Pos2, Rect, Sense, pos2, vec2};
use egui_dockspace::{DockStyle, PaneResponse};

use super::*;

const ROOT: SurfaceId = SurfaceId::new(1);
const SECONDARY: SurfaceId = SurfaceId::new(2);
const FIRST_PANE: ItemId = ItemId::new(1);
const MARKER: Color32 = Color32::from_rgb(53, 101, 137);

struct Panes;

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        Some(format!("Pane {}", item.get()).into())
    }

    fn ui(&mut self, item: ItemId, ui: &mut Ui) -> PaneResponse {
        let bounds = ui.max_rect();
        ui.painter().rect_filled(bounds, 0.0, MARKER);
        let response = ui.interact(bounds, pane_id(item), Sense::click());
        PaneResponse::default().with_content(&response)
    }
}

fn pane_id(item: ItemId) -> Id {
    Id::unique(("composition-test-pane", item))
}

struct TestHost {
    app: NativeDockspaceApp<Panes>,
    receivers: NativeReceiverStore,
    context: Context,
    window: NativeWindowBinding,
    viewport: Rect,
}

impl TestHost {
    fn new(root: DockspaceNode) -> Self {
        let layout = DockspaceLayout::new([
            DockspaceSurfaceLayout::new(ROOT, DockspaceRootLayout::new(RootId::new(1), root)),
            DockspaceSurfaceLayout::new(
                SECONDARY,
                DockspaceRootLayout::new(
                    RootId::new(2),
                    DockspaceNode::central_tabs([ItemId::new(9)]),
                ),
            ),
        ])
        .unwrap();
        let style = DockStyle::default();
        let mut policy = DockPolicy::default();
        policy.set_close_capability(CloseCapability::DeferredAllowed);
        let session = DockspaceSession::from_layout_with_presentation_config(
            layout,
            policy,
            style.presentation_config().unwrap(),
        )
        .unwrap();
        let app =
            NativeDockspaceApp::new(Id::unique("composition-test"), session, ROOT, Panes, style)
                .unwrap();
        let mut receivers = NativeReceiverStore::default();
        let root = {
            let mut state = app.state.borrow_mut();
            state
                .session
                .configure_managed_native_capabilities(
                    NativeHostCapabilities::none_supported()
                        .with(NativeHostCapability::AuthoritativeInventory)
                        .with(NativeHostCapability::CloseCancellation),
                )
                .unwrap();
            state
                .session
                .register_native_root(ROOT, HostWindowToken::new(1))
                .unwrap();
            service(&mut state.session, &mut receivers)
                .inputs()
                .iter()
                .find_map(|outcome| match outcome {
                    HostInputOutcome::NativeSurfaceRegistered { binding } => Some(*binding),
                    _ => None,
                })
                .unwrap()
        };
        let mut host = Self {
            app,
            receivers,
            context: Context::default(),
            window: root.window(),
            viewport: Rect::ZERO,
        };
        host.resize(640.0, 480.0);
        host
    }

    fn resize(&mut self, width: f32, height: f32) {
        self.observe_client(width, height, 1.0, NativeCloseState::Clear);
    }

    fn observe_client(&mut self, width: f32, height: f32, zoom: f32, close: NativeCloseState) {
        self.viewport = Rect::from_min_size(Pos2::ZERO, vec2(width, height) / zoom);
        let bounds = PhysicalRect::new(0.0, 0.0, f64::from(width), f64::from(height)).unwrap();
        let scale = ScaleFactor::new(1.0).unwrap();
        let mut state = self.app.state.borrow_mut();
        state
            .session
            .report_managed_native_snapshot(
                [(
                    self.window,
                    NativeWindowFacts::live()
                        .with_content_bounds(bounds)
                        .with_outer_bounds(bounds)
                        .with_native_scale_factor(scale)
                        .with_presentation_scale_factor(ScaleFactor::new(f64::from(zoom)).unwrap())
                        .with_input(NativeWindowInputState::ReceivesInput, None)
                        .with_presentation(NativeWindowPresentationState::Visible)
                        .with_close(close, None),
                )],
                NativeWorkAreaRoster::Unknown,
            )
            .unwrap();
        service(&mut state.session, &mut self.receivers);
    }

    fn defer_close(&mut self) -> (CloseRequestId, DeferredCloseToken) {
        let mut state = self.app.state.borrow_mut();
        let session = &mut state.session;
        session
            .publish_native_close(self.window, NativeCloseState::Requested, None)
            .unwrap();
        let observed = service(session, &mut self.receivers);
        let close = observed
            .inputs()
            .iter()
            .find_map(|input| match input {
                HostInputOutcome::NativeCloseObservationApplied { close_requests } => {
                    close_requests.first().copied()
                }
                _ => None,
            })
            .unwrap();
        session
            .request_native_surface_close(close, NativeSurfaceCloseAction::RetainLayout)
            .unwrap();
        let requested = service(session, &mut self.receivers);
        let [HostInputOutcome::NativeSurfaceCloseRequested { plan, .. }] = requested.inputs()
        else {
            panic!("one root close plan: {requested:?}");
        };
        let mut frame = session
            .begin_native_host_frame(|query| self.receivers.resolve(query))
            .unwrap();
        for (index, item) in plan.items().iter().enumerate() {
            let decision = if index == 0 {
                CloseDecision::Deferred
            } else {
                CloseDecision::Allow
            };
            frame
                .resolve_close(plan.request(), item.token(), decision)
                .unwrap();
        }
        native_support::defer_unpainted_surfaces(&mut frame).unwrap();
        let report = frame.commit().unwrap();
        let continuation = report
            .inputs()
            .iter()
            .find_map(|input| match input {
                HostInputOutcome::CloseDecisionProcessed {
                    resolution: DockspaceCloseResolution::Deferred { continuation, .. },
                    ..
                } => Some(*continuation),
                _ => None,
            })
            .expect("the root close waits on the application decision");
        (plan.request(), continuation)
    }

    fn veto_and_clear(&mut self, request: CloseRequestId, continuation: DeferredCloseToken) {
        let mut state = self.app.state.borrow_mut();
        let session = &mut state.session;
        let mut frame = session
            .begin_native_host_frame(|query| self.receivers.resolve(query))
            .unwrap();
        frame
            .continue_deferred_close(request, continuation, DeferredCloseDecision::Veto)
            .unwrap();
        native_support::defer_unpainted_surfaces(&mut frame).unwrap();
        let mut report = frame.commit().unwrap();
        let [effect] = report.take_native_effects().try_into().unwrap();
        let Some(NativeEffectAcknowledgement::Close(ack)) = effect.accepted() else {
            panic!("veto must issue one native close cancellation");
        };
        session
            .publish_native_close(self.window, NativeCloseState::Clear, Some(ack))
            .unwrap();
        service(session, &mut self.receivers);
    }

    fn encode(
        &mut self,
        placements: Option<&[NativeSurfacePlacement]>,
        now: Duration,
        chrome: impl FnOnce(&mut Ui),
    ) -> Result<(PaintRun, egui::FullOutput), NativeRuntimeError> {
        let mut draw = PaintRun::new();
        self.context.begin_pass(egui::RawInput {
            screen_rect: Some(self.viewport),
            time: Some(now.as_secs_f64()),
            ..Default::default()
        });
        let result = self.context.root_ui(|ui| {
            chrome(ui);
            let region = RootRegion {
                ui: ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt("native-dockspace-root")
                        .max_rect(ui.available_rect_before_wrap()),
                ),
                placements: placements.map(<[_]>::to_vec),
            };
            draw.encode(Encode {
                state: &mut self.app.state.borrow_mut(),
                region,
                binding: self.window,
                receivers: &self.receivers,
                touch_menu: None,
                external_preview: None,
                #[cfg(feature = "motion")]
                now,
            })
        });
        let mut output = self.context.end_pass();
        output.textures_delta.clear();
        result.map(|()| (draw, output))
    }

    fn present(&mut self, draw: &mut PaintRun, output: &mut egui::FullOutput) -> Vec<SurfaceId> {
        let mut state = self.app.state.borrow_mut();
        let (mut report, proven) = draw.finish(&mut state, output).unwrap().unwrap();
        assert!(
            proven,
            "the final egui pass must contain exact native outputs"
        );
        for &binding in report.native_placement_detachments() {
            self.receivers.retire_binding(binding);
        }
        let outputs = report.take_painted_outputs();
        let painted = outputs.iter().map(PaintedSurfaceOutput::surface).collect();
        let bindings = state
            .session
            .native_surface_bindings_for_window(self.window)
            .collect::<Vec<_>>();
        let pass =
            NativeReceiverPass::capture(&self.context, ViewportId::ROOT, output.pixels_per_point)
                .unwrap();
        let staged = NativeReceiverStore::stage_outputs(
            &pass,
            self.window,
            &bindings,
            &outputs,
            &draw.paints,
        )
        .unwrap();
        state
            .session
            .report_surface_presentations(outputs, SurfacePresentationResult::Presented)
            .unwrap();
        self.receivers.renderer_presented(staged);
        service(&mut state.session, &mut self.receivers);
        painted
    }

    fn render(&mut self, placements: Option<&[NativeSurfacePlacement]>) -> Vec<SurfaceId> {
        let (mut draw, mut output) = self.encode(placements, Duration::ZERO, |_| {}).unwrap();
        self.present(&mut draw, &mut output)
    }

    fn roster(&self) -> Vec<NativeSurfaceBinding> {
        self.app
            .state
            .borrow()
            .session
            .native_surface_bindings_for_window(self.window)
            .collect()
    }

    fn clicked_widget_at(&self, point: Pos2) -> Option<Id> {
        self.context
            .capture_completed_pass_hit_authority(ViewportId::ROOT)
            .unwrap()
            .hit_test(point)
            .unwrap()
            .click()
            .map(|hit| hit.id())
    }
}

fn service(session: &mut DockspaceSession, receivers: &mut NativeReceiverStore) -> HostFrameReport {
    let mut frame = session
        .begin_native_host_frame(|query| receivers.resolve(query))
        .unwrap();
    native_support::defer_unpainted_surfaces(&mut frame).unwrap();
    let report = frame.commit().unwrap();
    receivers.commit_presentations(report.surface_presentation_commits());
    report
}

fn placement(
    surface: SurfaceId,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> NativeSurfacePlacement {
    NativeSurfacePlacement::new(
        surface,
        LogicalSize::new(width, height).unwrap(),
        PhysicalPoint::new(x, y).unwrap(),
        ScaleFactor::new(1.0).unwrap(),
        PhysicalRect::new(x, y, width, height).unwrap(),
    )
}

#[test]
fn returning_to_default_root_restores_one_exact_placement_and_tracks_resizes() {
    let mut host = TestHost::new(DockspaceNode::central_tabs([FIRST_PANE]));
    let shared = [
        placement(ROOT, 40.0, 20.0, 240.0, 440.0),
        placement(SECONDARY, 300.0, 20.0, 300.0, 440.0),
    ];
    assert_eq!(host.render(Some(&shared)), [ROOT, SECONDARY]);
    let predecessor = host.roster();
    assert_eq!(host.render(None), [ROOT]);
    let default = host.roster();
    assert_eq!(default.len(), 1);
    assert!(!predecessor.contains(&default[0]));
    let root_placement = |host: &TestHost, binding| {
        host.app
            .state
            .borrow()
            .session
            .native_surface_placement(binding)
    };
    assert_eq!(
        root_placement(&host, default[0]),
        Some(placement(ROOT, 0.0, 0.0, 640.0, 480.0))
    );
    assert_eq!(
        host.clicked_widget_at(pos2(500.0, 250.0)),
        Some(pane_id(FIRST_PANE))
    );

    assert_eq!(host.render(None), [ROOT]);
    assert_eq!(
        host.roster(),
        default,
        "an identical default pass keeps its binding"
    );
    host.resize(800.0, 500.0);
    assert_eq!(host.render(None), [ROOT]);
    assert_eq!(
        host.roster(),
        default,
        "resizing the client must keep the binding"
    );
    assert_eq!(
        root_placement(&host, host.roster()[0]),
        Some(placement(ROOT, 0.0, 0.0, 800.0, 500.0))
    );
    assert_eq!(
        host.clicked_widget_at(pos2(750.0, 250.0)),
        Some(pane_id(FIRST_PANE))
    );
}

#[test]
fn deferred_root_close_keeps_painting_when_composition_changes() {
    let mut host = TestHost::new(DockspaceNode::central_tabs([FIRST_PANE]));
    let shared = [
        placement(ROOT, 40.0, 20.0, 240.0, 440.0),
        placement(SECONDARY, 300.0, 20.0, 300.0, 440.0),
    ];
    assert_eq!(host.render(Some(&shared)), [ROOT, SECONDARY]);
    let roster = host.roster();
    let (request, continuation) = host.defer_close();
    host.observe_client(800.0, 520.0, 1.0, NativeCloseState::Requested);
    assert_eq!(host.render(Some(&shared[..1])), [ROOT, SECONDARY]);
    assert_eq!(host.render(None), [ROOT, SECONDARY]);
    assert_eq!(host.roster(), roster);
    assert_eq!(
        host.clicked_widget_at(pos2(420.0, 240.0)),
        Some(pane_id(ItemId::new(9)))
    );

    host.veto_and_clear(request, continuation);
    assert_eq!(host.render(None), [ROOT]);
    assert_eq!(host.roster().len(), 1);
    assert_eq!(
        host.clicked_widget_at(pos2(710.0, 240.0)),
        Some(pane_id(FIRST_PANE))
    );
}

#[test]
fn deferred_root_close_survives_an_egui_zoom_before_the_native_observation() {
    let mut host = TestHost::new(DockspaceNode::central_tabs([FIRST_PANE]));
    assert_eq!(host.render(None), [ROOT]);
    let roster = host.roster();
    let (request, continuation) = host.defer_close();
    let (mut draw, mut output) = host
        .encode(None, Duration::ZERO, |ui| ui.ctx().set_zoom_factor(1.25))
        .unwrap();
    assert_eq!(host.present(&mut draw, &mut output), [ROOT]);
    let (mut draw, mut output) = host.encode(None, Duration::ZERO, |_| {}).unwrap();
    assert_eq!(output.pixels_per_point, 1.25);
    let (mut report, proven) = draw
        .finish(&mut host.app.state.borrow_mut(), &mut output)
        .unwrap()
        .unwrap();
    assert!(
        !proven,
        "the new scale needs a native observation before presentation"
    );
    assert!(report.take_painted_outputs().is_empty());

    host.observe_client(800.0, 500.0, 1.25, NativeCloseState::Requested);
    assert_eq!(host.render(None), [ROOT]);
    assert_eq!(host.roster(), roster);
    assert_eq!(
        host.clicked_widget_at(pos2(580.0, 240.0)),
        Some(pane_id(FIRST_PANE))
    );
    host.veto_and_clear(request, continuation);
}

#[test]
fn shutdown_rolls_back_the_in_flight_root_composition() {
    let mut host = TestHost::new(DockspaceNode::central_tabs([FIRST_PANE]));
    assert_eq!(host.render(None), [ROOT]);
    let original = host.roster();
    let shared = [
        placement(ROOT, 40.0, 20.0, 240.0, 440.0),
        placement(SECONDARY, 300.0, 20.0, 300.0, 440.0),
    ];
    let (mut draw, mut output) = host.encode(Some(&shared), Duration::ZERO, |_| {}).unwrap();
    assert_eq!(host.roster(), original);

    host.app.request_shutdown();
    assert!(
        draw.finish(&mut host.app.state.borrow_mut(), &mut output)
            .unwrap()
            .is_none()
    );

    assert_eq!(host.roster(), original);
    let mut state = host.app.state.borrow_mut();
    let next = state
        .session
        .begin_native_host_frame(|query| host.receivers.resolve(query))
        .unwrap();
    assert_eq!(
        next.native_surface_bindings_for_window(host.window)
            .collect::<Vec<_>>(),
        original
    );
}

#[test]
fn exact_duplicate_placement_is_rejected_before_encoding() {
    let mut host = TestHost::new(DockspaceNode::central_tabs([FIRST_PANE]));
    let root = placement(ROOT, 40.0, 20.0, 240.0, 440.0);
    let other = placement(SECONDARY, 300.0, 20.0, 300.0, 440.0);
    assert_eq!(host.render(Some(&[root, other])), [ROOT, SECONDARY]);
    let roster = host.roster();
    let error = host
        .encode(Some(&[root, root]), Duration::ZERO, |_| {})
        .err()
        .expect("an exact duplicate must reach core validation before any pane is measured");
    assert!(error.to_string().contains("already registered"), "{error}");
    assert_eq!(host.roster(), roster);
}

#[test]
fn transformed_parent_clips_placed_pixels_and_hits_in_viewport_space() {
    let mut host = TestHost::new(DockspaceNode::central_tabs([FIRST_PANE]));
    let root = placement(ROOT, 160.0, 80.0, 320.0, 240.0);
    let (mut draw, mut output) = host
        .encode(Some(&[root]), Duration::ZERO, |ui| {
            let transform = egui::emath::TSTransform::new(vec2(120.0, 40.0), 2.0);
            ui.ctx().set_transform_layer(ui.layer_id(), transform);
            ui.set_clip_rect(Rect::from_min_max(pos2(20.0, 20.0), pos2(140.0, 110.0)));
        })
        .unwrap();
    let clip = output
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == MARKER => Some(shape.clip_rect),
            _ => None,
        })
        .expect("the pane inside the transformed parent must be visible");
    assert_eq!(clip.right_bottom(), pos2(400.0, 260.0));
    assert_eq!(
        host.clicked_widget_at(pos2(240.0, 190.0)),
        Some(pane_id(FIRST_PANE))
    );
    assert_ne!(
        host.clicked_widget_at(pos2(420.0, 190.0)),
        Some(pane_id(FIRST_PANE))
    );
    assert_eq!(host.present(&mut draw, &mut output), [ROOT]);
}

#[test]
fn fully_clipped_composed_layer_leaves_the_visible_layer_at_its_origin() {
    let mut host = TestHost::new(DockspaceNode::central_tabs([FIRST_PANE]));
    let origin = PhysicalPoint::new(100.0, 100.0).unwrap();
    let hidden = NativeSurfacePlacement::new(
        SECONDARY,
        LogicalSize::new(160.0, 120.0).unwrap(),
        origin,
        ScaleFactor::new(1.0).unwrap(),
        PhysicalRect::new(origin.x(), origin.y(), 0.0, 0.0).unwrap(),
    );
    let visible = placement(ROOT, 0.0, 0.0, 320.0, 300.0);
    host.encode(Some(&[visible, hidden]), Duration::ZERO, |_| {})
        .unwrap();
    let point = pos2(100.0, 100.0);
    let beneath = host.context.layer_id_at(point - vec2(1.0, 1.0)).unwrap();
    assert_eq!(host.context.layer_id_at(point), Some(beneath));
    assert_eq!(host.clicked_widget_at(point), Some(pane_id(FIRST_PANE)));
}

#[cfg(feature = "motion")]
#[test]
fn structural_motion_requests_another_native_redraw_until_it_settles() {
    use dockspace::model::{DockPlacement, DockspaceAxis};

    let second = ItemId::new(2);
    let third = ItemId::new(3);
    let split = DockspaceNode::equal_split(
        DockspaceAxis::Horizontal,
        [FIRST_PANE, second, third].map(|item| DockspaceNode::tabs([item])),
    )
    .unwrap();
    let mut host = TestHost::new(split);
    assert_eq!(host.render(None), [ROOT]);
    {
        let mut state = host.app.state.borrow_mut();
        let mut frame = state
            .session
            .begin_native_host_frame(|query| host.receivers.resolve(query))
            .unwrap();
        frame
            .dock_item_current(third, DockPlacement::After(FIRST_PANE))
            .unwrap();
        native_support::defer_unpainted_surfaces(&mut frame).unwrap();
        assert!(frame.commit().unwrap().workspace_changed());
    }

    for (seconds, expected) in [(1, true), (6, false)] {
        let (mut draw, mut output) = host
            .encode(None, Duration::from_secs(seconds), |_| {})
            .unwrap();
        assert_eq!(host.present(&mut draw, &mut output), [ROOT]);
        let state = host.app.state.borrow();
        let [paint] = draw.paints.as_slice() else {
            panic!("the root must produce exactly one paint");
        };
        assert_eq!(state.session.surface_motion_is_active(ROOT), expected);
        assert!(
            !paint.motion_needs_repaint(),
            "this pass only animates core pane geometry"
        );
        assert_eq!(paint_motion_needs_repaint(&state.session, paint), expected);
    }
}
