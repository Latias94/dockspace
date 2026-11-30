//! Synchronous presentation and replacement of a shared window framebuffer.

use dockspace::geometry::{LogicalRect, LogicalSize, PhysicalPoint, PhysicalRect, ScaleFactor};
use dockspace::model::{
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, RootId,
};
use dockspace::runtime::{
    DockspaceSession,
    native::{
        HostWindowToken, NativeLocalPointerFact, NativeLocalPointerLocation, NativePointerEvent,
        NativePointerInput, NativePointerOwner, NativePointerRoster, NativeSurfacePlacement,
        NativeWindowFacts, NativeWindowInputState, NativeWindowPresentationState,
        NativeWorkAreaRoster,
    },
    paint::{SurfacePresentationResult, SurfaceUnavailableReason, UniformSurfaceMetrics},
    pointer::{PointerButton, PointerId},
};
use egui_dockspace::{DockInputConfig, DockStyle, native_support};

use super::test_support::{commit_receiver_presentations, run_pass};
use super::tests::TestPanes;
use super::*;
use crate::host_frame::paint_surface;

const A: SurfaceId = SurfaceId::new(1);
const B: SurfaceId = SurfaceId::new(2);

fn idle(session: &mut DockspaceSession) {
    let mut frame = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
}

#[test]
#[allow(
    clippy::too_many_lines,
    reason = "the regression paints a real two-surface hit graph, replaces it with application UI and commits one physical window output"
)]
fn synchronous_shared_window_outputs_settle_and_retire_receivers_together() {
    let layout = DockspaceLayout::new([A, B].map(|surface| {
        DockspaceSurfaceLayout::new(
            surface,
            DockspaceRootLayout::new(
                RootId::new(surface.get()),
                DockspaceNode::central_tabs([ItemId::new(surface.get())]),
            ),
        )
    }))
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
        .register_native_root(A, HostWindowToken::new(1))
        .unwrap();
    idle(&mut session);
    let window = session.native_window_bindings().next().unwrap();
    let original = session
        .native_surface_bindings_for_window(window)
        .next()
        .unwrap();
    let scale = ScaleFactor::new(1.0).unwrap();
    let bounds = PhysicalRect::new(0.0, 0.0, 640.0, 480.0).unwrap();
    session
        .report_managed_native_snapshot(
            [(
                window,
                NativeWindowFacts::live()
                    .with_content_bounds(bounds)
                    .with_outer_bounds(bounds)
                    .with_native_scale_factor(scale)
                    .with_presentation_scale_factor(scale)
                    .with_input(NativeWindowInputState::ReceivesInput, None)
                    .with_presentation(NativeWindowPresentationState::Visible),
            )],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
    idle(&mut session);
    let mut frame = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    frame
        .set_native_surface_placements(
            window,
            &[A, B].map(|surface| {
                let x = if surface == A { 0.0 } else { 320.0 };
                NativeSurfacePlacement::new(
                    surface,
                    LogicalSize::new(640.0, 480.0).unwrap(),
                    PhysicalPoint::new(0.0, 0.0).unwrap(),
                    scale,
                    PhysicalRect::new(x, 0.0, 320.0, 480.0).unwrap(),
                )
            }),
        )
        .unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
    let bindings = session
        .native_surface_bindings_for_window(window)
        .collect::<Vec<_>>();
    assert_eq!(bindings.len(), 2);
    assert!(!session.is_current_native_binding(original));
    let mut measured = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    for (surface, x) in [(A, 0.0), (B, 320.0)] {
        measured
            .measure_surface(
                surface,
                UniformSurfaceMetrics::new(
                    LogicalRect::new(x, 0.0, 320.0, 480.0).unwrap(),
                    LogicalSize::new(32.0, 24.0).unwrap(),
                    80.0,
                )
                .unwrap(),
            )
            .unwrap();
    }
    measured.commit().unwrap();

    let context = egui::Context::default();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(640.0, 480.0),
        )),
        ..Default::default()
    };
    let mut panes = TestPanes;
    let style = DockStyle::default();
    let mut receivers = NativeReceiverStore::default();
    let mut committed = None;
    let mut old_b = None;
    for result in [
        SurfacePresentationResult::Presented,
        SurfacePresentationResult::Dropped,
    ] {
        let mut frame = session
            .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
            .unwrap();
        let (mut full_output, mut paints) = run_pass(&context, input.clone(), |ui| {
            [A, B].map(|surface| {
                let x = if surface == A { 0.0_f32 } else { 320.0_f32 };
                if surface == B {
                    old_b = frame
                        .paint_plan(B)
                        .unwrap()
                        .unwrap()
                        .tab_receiver(ItemId::new(2));
                }
                let mut child = ui.new_child(egui::UiBuilder::new().id_salt(surface).max_rect(
                    egui::Rect::from_min_size(egui::pos2(x, 0.0), egui::vec2(320.0, 480.0)),
                ));
                paint_surface(
                    &mut frame,
                    egui::Id::unique(surface),
                    surface,
                    &mut child,
                    &mut panes,
                    &style,
                    &DockInputConfig::default(),
                )
                .unwrap()
            })
        });
        assert!(native_support::validate_final_outputs(
            paints.iter().map(|paint| &**paint),
            &mut full_output
        ));
        for paint in &mut paints {
            assert!(paint.confirm_into(&mut frame).unwrap());
        }
        let outputs = frame.commit().unwrap().take_painted_outputs();
        assert_eq!(outputs.len(), 2);
        let pass = NativeReceiverPass::capture(
            &context,
            egui::ViewportId::ROOT,
            full_output.pixels_per_point,
        )
        .unwrap();
        full_output.drop_without_applying_deltas();
        let stage = |window, bindings: &[NativeSurfaceBinding]| {
            NativeReceiverStore::stage_outputs(&pass, window, bindings, &outputs, &paints)
        };
        if result == SurfacePresentationResult::Presented {
            let a = *bindings
                .iter()
                .find(|binding| binding.surface() == A)
                .unwrap();
            let b = *bindings
                .iter()
                .find(|binding| binding.surface() == B)
                .unwrap();
            for wrong_bindings in [&[a, b, b][..], &[original, b][..]] {
                assert_eq!(
                    stage(window, wrong_bindings).unwrap_err(),
                    NativeReceiverStageError::BindingMismatch
                );
            }
            let foreign = super::tests::binding(2).window();
            assert_eq!(
                stage(foreign, &bindings).unwrap_err(),
                NativeReceiverStageError::BindingMismatch
            );
        }
        let staged = stage(window, &bindings).unwrap();
        assert!(!receivers.has_pending_commit());
        session
            .report_surface_presentations(outputs, result)
            .unwrap();
        match result {
            SurfacePresentationResult::Presented => {
                receivers.renderer_presented(staged);
                assert!(receivers.has_pending_commit());
                assert!(receivers.presented.is_empty());
            }
            SurfacePresentationResult::Dropped => drop(staged),
        }
        commit_receiver_presentations(&mut session, &mut receivers);
        assert!(!receivers.has_pending_commit());
        let artifacts = [A, B].map(|surface| {
            let entry = &receivers.presented[&surface][0];
            assert!(receivers.references_binding(entry.binding));
            assert!(
                session
                    .presented_surface(surface)
                    .unwrap()
                    .matches_presentation_artifact(entry.artifact)
            );
            entry.artifact
        });
        if let Some(committed) = committed {
            assert_eq!(
                artifacts, committed,
                "dropping a draw retains the prior presentation"
            );
        } else {
            committed = Some(artifacts);
        }
    }

    run_pass(&context, input, |ui| {
        let _ = ui.button("Application UI replaced the complete native framebuffer");
    })
    .0
    .drop_without_applying_deltas();
    receivers.retire_window(window);
    assert!(
        bindings
            .iter()
            .all(|binding| !receivers.references_binding(*binding))
    );
    let mut frame = session
        .begin_native_host_frame(|query| receivers.resolve(query))
        .unwrap();
    for binding in &bindings {
        frame
            .defer_surface(
                binding.surface(),
                SurfaceUnavailableReason::SurfaceUnavailable,
            )
            .unwrap();
    }
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    let report = frame.commit().unwrap();
    receivers.commit_presentations(report.surface_presentation_commits());
    assert!(
        [A, B]
            .into_iter()
            .all(|surface| session.presented_surface(surface).is_none())
    );

    let point = old_b.unwrap().center();
    let coordinates = session.native_local_coordinates(window).unwrap();
    let geometry = coordinates.geometry();
    let sample = coordinates
        .capture(
            window,
            NativeLocalPointerFact::new(
                PhysicalPoint::new(point.x(), point.y()).unwrap(),
                geometry.content_size(),
                geometry.native_scale_factor(),
            ),
            geometry,
        )
        .unwrap();
    let version = session.version();
    session
        .record_native_pointer(NativePointerInput::new_local(
            PointerId::new(1),
            NativePointerEvent::ButtonPressed(PointerButton::Primary),
            NativeLocalPointerLocation::Exact(sample),
            NativePointerOwner::Native(window),
            NativePointerOwner::Native(window),
        ))
        .unwrap();
    let mut frame = session
        .begin_native_host_frame(|query| receivers.resolve(query))
        .unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
    assert_eq!(session.version(), version);
    assert!(
        !session.has_active_gesture(),
        "the application's framebuffer cannot inherit B's old hit graph"
    );
}
