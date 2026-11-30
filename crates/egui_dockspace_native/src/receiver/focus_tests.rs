use dockspace::geometry::{LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect, ScaleFactor};
use dockspace::model::{
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, RootId,
};
use dockspace::runtime::{
    DockspaceSession, HostInputOutcome,
    native::{
        HostWindowToken, NativeCloseState, NativePointerRoster, NativeSurfacePlacement,
        NativeWindowFacts, NativeWindowPresentationState, NativeWorkAreaRoster,
    },
    paint::{SurfacePresentationResult, SurfaceUnavailableReason, UniformSurfaceMetrics},
};
use egui_dockspace::{DockStyle, PaneResponse, PaneView, native_support};

use super::test_support::{present_completed_output, run_pass};
use super::*;
use crate::host_frame::paint_surface;

const ROOT_SURFACE: SurfaceId = SurfaceId::new(1);
const SURFACE: SurfaceId = SurfaceId::new(2);
const EDITOR: ItemId = ItemId::new(1);

struct Editor {
    target: egui::Id,
    text: String,
}

impl PaneView for Editor {
    fn title(&self, _: ItemId) -> Option<egui::WidgetText> {
        Some("Editor".into())
    }

    fn ui(&mut self, _: ItemId, ui: &mut egui::Ui) -> PaneResponse {
        ui.add(egui::TextEdit::singleline(&mut self.text).id(self.target));
        PaneResponse::default()
    }

    fn focus_target(&self, item: ItemId) -> Option<egui::Id> {
        (item == EDITOR).then_some(self.target)
    }
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "the regression crosses native snapshot, presentation retirement and real egui focus passes"
)]
fn minimized_surface_keeps_editor_focus_without_presented_receiver_authority() {
    let layout = DockspaceLayout::new([
        DockspaceSurfaceLayout::new(
            ROOT_SURFACE,
            DockspaceRootLayout::new(
                RootId::new(1),
                DockspaceNode::central_tabs([ItemId::new(2)]),
            ),
        ),
        DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(RootId::new(2), DockspaceNode::central_tabs([EDITOR])),
        ),
    ])
    .unwrap();
    let style = DockStyle::default();
    let instance = egui::Id::unique("minimized-workspace");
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
        .configure_managed_native_capabilities(super::test_support::managed_capabilities())
        .unwrap();
    session
        .register_native_root(ROOT_SURFACE, HostWindowToken::new(1))
        .unwrap();
    let mut registration = session.begin_host_frame().unwrap();
    registration
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    let registration = registration.commit().unwrap();
    let initial_root = registration
        .inputs()
        .iter()
        .find_map(|outcome| match outcome {
            HostInputOutcome::NativeSurfaceRegistered { binding } => Some(*binding),
            _ => None,
        })
        .unwrap();
    let window = initial_root.window();
    let bounds = PhysicalRect::new(0.0, 0.0, 640.0, 480.0).unwrap();
    let scale = ScaleFactor::new(1.0).unwrap();
    let facts = NativeWindowFacts::live()
        .with_content_bounds(bounds)
        .with_outer_bounds(bounds)
        .with_native_scale_factor(scale)
        .with_presentation_scale_factor(scale)
        .with_presentation(NativeWindowPresentationState::Visible)
        .with_close(NativeCloseState::Clear, None);
    session
        .report_managed_native_snapshot([(window, facts)], NativeWorkAreaRoster::Unknown)
        .unwrap();
    let placements = [(ROOT_SURFACE, 0.0), (SURFACE, 320.0)].map(|(surface, x)| {
        NativeSurfacePlacement::new(
            surface,
            LogicalSize::new(320.0, 480.0).unwrap(),
            PhysicalPoint::new(x, 0.0).unwrap(),
            scale,
            PhysicalRect::new(x, 0.0, 320.0, 480.0).unwrap(),
        )
    });
    let mut shared = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    shared
        .set_native_surface_placements(window, &placements)
        .unwrap();
    shared
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    shared.commit().unwrap();
    let binding = session
        .native_surface_bindings_for_window(window)
        .find(|binding| binding.surface() == SURFACE)
        .unwrap();
    let mut measured = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    measured
        .measure_surface(
            SURFACE,
            UniformSurfaceMetrics::new(
                LogicalRect::new(0.0, 0.0, 320.0, 480.0).unwrap(),
                LogicalSize::new(32.0, 24.0).unwrap(),
                80.0,
            )
            .unwrap(),
        )
        .unwrap();
    measured.commit().unwrap();
    let context = egui::Context::default();
    let mut editor = Editor {
        target: egui::Id::unique("minimized-editor"),
        text: "original".into(),
    };
    let mut frame = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    let (full_output, mut paint) = run_pass(
        &context,
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(320.0, 480.0),
            )),
            ..Default::default()
        },
        |ui| {
            let paint = paint_surface(
                &mut frame,
                instance,
                SURFACE,
                ui,
                &mut editor,
                &style,
                &egui_dockspace::DockInputConfig::default(),
            )
            .unwrap();
            ui.memory_mut(|memory| memory.request_focus(editor.target));
            paint
        },
    );
    assert!(paint.confirm_into(&mut frame).unwrap());
    let output = frame
        .commit()
        .unwrap()
        .take_painted_outputs()
        .pop()
        .unwrap();
    let mut receivers = NativeReceiverStore::default();
    present_completed_output(
        &mut receivers,
        &mut session,
        &context,
        full_output,
        binding,
        output,
        &paint,
    );
    assert!(session.presented_surface(SURFACE).is_some());
    assert!(
        !receivers
            .presented_focus_bindings(
                SURFACE,
                egui::ViewportId::ROOT,
                session.presented_surface(SURFACE)
            )
            .is_empty()
    );

    let mut successor = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    let execution = successor
        .paint_plan(SURFACE)
        .unwrap()
        .unwrap()
        .execute_surface_program(|_| Ok::<(), ()>(()))
        .unwrap();
    successor.confirm_surface_painted(execution).unwrap();
    let successor = successor
        .commit()
        .unwrap()
        .take_painted_outputs()
        .pop()
        .unwrap();
    session
        .report_surface_presentation(successor, SurfacePresentationResult::Dropped)
        .unwrap();

    session
        .report_managed_native_snapshot(
            [(
                window,
                facts.with_presentation(NativeWindowPresentationState::Minimized),
            )],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
    let mut skipped = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    let current = skipped.presented_surface(SURFACE);
    assert!(current.is_none());
    assert!(
        receivers
            .presented_focus_bindings(SURFACE, egui::ViewportId::ROOT, current)
            .is_empty()
    );
    skipped
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    let report = skipped.commit().unwrap();
    receivers.commit_presentations(report.surface_presentation_commits());
    assert!(
        receivers.presented.is_empty(),
        "the minimized scene retires the prior receiver artifact"
    );

    session
        .report_managed_native_snapshot([(window, facts)], NativeWorkAreaRoster::Unknown)
        .unwrap();
    let mut skipped = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    assert!(skipped.presented_surface(SURFACE).is_none());
    skipped
        .set_native_surface_placements(window, &placements[..1])
        .unwrap();
    assert!(
        skipped
            .native_surface_bindings_for_window(window)
            .all(|binding| binding.surface() != SURFACE)
    );
    let retained_focus = receivers.presented_focus_bindings(
        SURFACE,
        egui::ViewportId::ROOT,
        skipped.presented_surface(SURFACE),
    );
    skipped
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    let skipped = skipped.suspend();
    assert!(
        !session.is_current_native_binding(initial_root),
        "shared-window placement rebinding supersedes the initial root surface generation while keeping its physical window live"
    );
    for pass in 0..2 {
        context
            .run_ui(egui::RawInput::default(), |_| {
                // The window's committed roster remains authoritative while the next frame is suspended.
                for placement in session.native_surface_bindings_for_window(window) {
                    if let Some(surface) = session.view().surface(placement.surface()) {
                        native_support::retain_skipped_surface_input_state(&context, instance, surface, &editor);
                    }
                }
                assert!(
                    context.viewport(|viewport| viewport
                        .this_pass
                        .widgets
                        .get(editor.target)
                        .is_none())
                );
                if pass == 1 {
                    assert_eq!(
                        native_support::sample_host_focus(
                            &context,
                            session.view().surface(SURFACE).unwrap(),
                            &editor,
                            instance,
                            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0)),
                            retained_focus,
                        ),
                        dockspace::runtime::DockspaceHostFocus::Unknown,
                        "identity liveness alone must not become presentation-qualified focus evidence",
                    );
                }
            })
            .drop_without_applying_deltas();
        assert!(
            context.memory(|memory| memory.has_focus(editor.target)),
            "skipped pass {pass} must keep the existing editor identity alive"
        );
    }
    session.resume_update(skipped).unwrap().commit().unwrap();
    assert!(session.presented_surface(SURFACE).is_none());
    context
        .run_ui(
            egui::RawInput {
                events: vec![egui::Event::Text("~restored~".into())],
                ..Default::default()
            },
            |ui| {
                editor.ui(EDITOR, ui);
            },
        )
        .drop_without_applying_deltas();
    assert!(editor.text.contains("original"));
    assert!(
        editor.text.contains("~restored~"),
        "the returning editor must accept text without a second focus request"
    );
}
