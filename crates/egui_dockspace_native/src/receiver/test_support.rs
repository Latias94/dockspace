//! Synchronous output setup shared by native input regressions.

use dockspace::runtime::{
    DockspaceSession,
    native::{NativeHostCapabilities, NativeHostCapability, NativeSurfaceBinding},
    paint::{PaintedSurfaceOutput, SurfacePresentationResult, SurfaceUnavailableReason},
};
use egui_winit::egui;

use crate::host_frame::NativeSurfacePaint;

use super::{NativeReceiverAnswer, NativeReceiverPass, NativeReceiverStore};

pub(super) fn local_capabilities() -> NativeHostCapabilities {
    NativeHostCapabilities::none_supported()
        .with(NativeHostCapability::AuthoritativeInventory)
        .with(NativeHostCapability::PointerHitTestObservation)
        .with(NativeHostCapability::PointerHitTestControl)
        .with(NativeHostCapability::GlobalFocusObservation)
        .with(NativeHostCapability::CloseCancellation)
}

pub(super) fn managed_capabilities() -> NativeHostCapabilities {
    local_capabilities()
        .with(NativeHostCapability::NativeWindowLifecycle)
        .with(NativeHostCapability::GlobalWindowPlacement)
        .with(NativeHostCapability::WorkArea)
        .with(NativeHostCapability::WindowActivationControl)
}

pub(super) fn run_pass<T>(
    context: &egui::Context,
    input: egui::RawInput,
    paint: impl FnOnce(&mut egui::Ui) -> T,
) -> (egui::FullOutput, T) {
    context.begin_pass(input);
    let paint = context.root_ui(paint);
    (context.end_pass(), paint)
}

pub(super) fn present_completed_output(
    store: &mut NativeReceiverStore,
    session: &mut DockspaceSession,
    context: &egui::Context,
    full_output: egui::FullOutput,
    binding: NativeSurfaceBinding,
    output: PaintedSurfaceOutput,
    paint: &NativeSurfacePaint,
) {
    let pass =
        NativeReceiverPass::capture(context, paint.viewport_id(), full_output.pixels_per_point)
            .expect("the completed pass captures hit authority");
    full_output.drop_without_applying_deltas();
    let staged = NativeReceiverStore::stage_outputs(
        &pass,
        binding.window(),
        &[binding],
        std::slice::from_ref(&output),
        std::slice::from_ref(paint),
    )
    .expect("receiver staging matches the rendered output");
    session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .expect("the renderer result records");
    store.renderer_presented(staged);
    commit_receiver_presentations(session, store);
}

pub(super) fn commit_receiver_presentations(
    session: &mut DockspaceSession,
    store: &mut NativeReceiverStore,
) {
    let mut frame = session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .expect("presentation settlement begins");
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .expect("presentation settlement needs no paint");
    let report = frame.commit().expect("presentation settlement commits");
    store.commit_presentations(report.surface_presentation_commits());
    for &binding in report.native_placement_detachments() {
        store.retire_binding(binding);
    }
}
