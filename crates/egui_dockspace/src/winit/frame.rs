//! One complete-output render attempt, shared by desktop and browser hosts.

use std::sync::Arc;

use dockspace_winit::RepaintScheduler;
use egui::{Context, FullOutput, ViewportId};
use web_time::Instant;
use winit::{
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow},
    window::{Window, WindowId},
};

use super::{
    ActionRequested, FrameControl, FrameReport, RepaintRequest, WinitApp, WinitError,
    WinitIntegration, host::install_renderer_resources, renderer::WgpuRenderer,
};

// The renderer releases its surface before the retained window is dropped.
pub(super) struct HostWindow {
    pub(super) renderer: WgpuRenderer,
    pub(super) integration: WinitIntegration,
    pub(super) window: Arc<Window>,
}

impl HostWindow {
    pub(super) fn render(
        &mut self,
        event_loop: &ActiveEventLoop,
        context: &Context,
        app: &mut (impl WinitApp + ?Sized),
        repaint: &mut RepaintScheduler,
    ) -> Result<FrameControl, WinitError> {
        repaint.frame_started(Instant::now());
        let id = self.window.id();
        let preparation = self.renderer.prepare_surface(&self.window);
        if let Ok(Some(format)) = preparation {
            install_renderer_resources(app, &mut self.renderer, id, format)?;
        }
        let mut input = self.integration.take_input(&self.window);
        app.prepare_input(&mut input)
            .map_err(WinitError::Application)?;
        let started = Instant::now();
        let output = app
            .update(context, input)
            .map_err(WinitError::Application)?;
        let update_duration = started.elapsed();
        let (output, receipt) = output.into_parts();
        let FullOutput {
            platform_output,
            textures_delta: _,
            shapes,
            pixels_per_point,
            mut viewport_output,
        } = stage_output(output, |delta| self.renderer.stage_textures(delta))?;
        // Preserve platform delivery while retaining read-only diagnostics for the app.
        let accesskit_update = platform_output.accesskit_update.clone();
        let commands = viewport_output
            .remove(&ViewportId::ROOT)
            .map(|output| output.commands);
        let response = self.integration.handle_output(
            &self.window,
            event_loop,
            platform_output,
            commands.into_iter().flatten(),
        );
        if response.repaint {
            repaint.request(Instant::now());
        }
        if response
            .actions
            .iter()
            .any(|action| matches!(action, ActionRequested::Screenshot(_)))
        {
            return Err(WinitError::ScreenshotUnsupported);
        }
        // Every redraw runs UI and attempts painting, satisfying PaintWhileHidden as well.
        let tessellation_started = Instant::now();
        let primitives = context.tessellate(shapes, pixels_per_point);
        let tessellation_duration = tessellation_started.elapsed();
        let paint_started = Instant::now();
        let presentation = self.renderer.paint_prepared(
            &self.window,
            pixels_per_point,
            &primitives,
            preparation,
            |surface| surface.get_current_texture(),
        );
        let paint_duration = paint_started.elapsed();
        let now = Instant::now();
        settle_presentation(&self.renderer, id, receipt, presentation, repaint, now);
        let frame_duration = started.elapsed();
        let control = app
            .frame_finished(FrameReport {
                context,
                presentation,
                drop_reason: self
                    .renderer
                    .drop_reason(id)
                    .map(super::renderer::DropReason::description),
                accesskit_update: accesskit_update.as_ref(),
                primitives: &primitives,
                update_duration,
                tessellation_duration,
                paint_duration,
                frame_duration,
            })
            .map_err(WinitError::Application)?;
        if response.close_requested {
            Ok(FrameControl::Exit)
        } else {
            Ok(control)
        }
    }
}

pub(super) fn stage_output(
    mut output: FullOutput,
    stage: impl FnOnce(egui::TexturesDelta),
) -> Result<FullOutput, WinitError> {
    // Take texture ownership even when rejecting output. Nonempty deltas must not be dropped.
    stage(std::mem::take(&mut output.textures_delta));
    if output
        .viewport_output
        .keys()
        .any(|id| *id != ViewportId::ROOT)
    {
        return Err(WinitError::AdditionalViewport);
    }
    Ok(output)
}

pub(super) fn settle_presentation(
    renderer: &WgpuRenderer,
    id: WindowId,
    receipt: crate::DockspaceOutputReceipt,
    presentation: crate::SurfacePresentationResult,
    repaint: &mut RepaintScheduler,
    now: Instant,
) {
    renderer.repaint_pacing(id).apply(repaint, now);
    receipt.report(presentation);
}

pub(super) enum WindowUpdate {
    Ignored,
    Input,
    Redraw,
    Destroyed,
}

pub(super) fn process_window_event(
    window: &Window,
    integration: &mut WinitIntegration,
    id: WindowId,
    event: &WindowEvent,
    repaint: &mut RepaintScheduler,
) -> WindowUpdate {
    if id != integration.window_id() {
        return WindowUpdate::Ignored;
    }
    match event {
        WindowEvent::Destroyed => WindowUpdate::Destroyed,
        WindowEvent::RedrawRequested => WindowUpdate::Redraw,
        _ => {
            let response = integration.on_window_event(window, event);
            if response.repaint
                || matches!(
                    event,
                    WindowEvent::Resized(_) | WindowEvent::Occluded(false)
                )
            {
                repaint.resume();
                repaint.request(Instant::now());
            }
            WindowUpdate::Input
        }
    }
}

pub(super) fn request_current_root_repaint(
    request: RepaintRequest,
    context: &Context,
    repaint: &mut RepaintScheduler,
) {
    if request.viewport_id() == ViewportId::ROOT && request.is_current(context) {
        repaint.request(request.deadline());
    }
}

/// Dispatches a due redraw and updates the event loop wait. A desktop window
/// whose backend withholds redraws may need the caller to run the frame directly.
pub(super) fn schedule_repaint(
    event_loop: &ActiveEventLoop,
    window: Option<&Window>,
    repaint: &mut RepaintScheduler,
    needs_direct_update: impl FnOnce(&Window) -> bool,
) -> bool {
    if event_loop.exiting() {
        return false;
    }
    if let Some(window) = window
        && repaint.take_due(Instant::now())
    {
        if needs_direct_update(window) {
            return true;
        }
        window.request_redraw();
    }
    set_repaint_wait(event_loop, window.and_then(|_| repaint.deadline()));
    false
}

pub(super) fn set_repaint_wait(event_loop: &ActiveEventLoop, deadline: Option<Instant>) {
    if !event_loop.exiting() {
        event_loop.set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
    }
}

#[cfg(test)]
mod tests {
    use super::{WinitError, stage_output};

    #[test]
    fn unsupported_viewport_retains_font_textures_without_panicking() {
        let context = egui::Context::default();
        context.set_embed_viewports(false);
        let output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.label("This first output contains a font texture.");
            ui.ctx().show_viewport_deferred(
                egui::ViewportId::from_hash_of("unsupported-window"),
                egui::ViewportBuilder::default(),
                |_, _| {},
            );
        });
        assert!(!output.textures_delta.is_empty());
        let mut pending = egui::TexturesDelta::default();
        let result = stage_output(output, |delta| pending.append(delta));
        let retained = !pending.is_empty();
        pending.clear();
        assert!(matches!(result, Err(WinitError::AdditionalViewport)));
        assert!(
            retained,
            "shutdown must own and retire the pending textures"
        );
    }
}
