//! Desktop smoke journey run by the custom host and by the X11 test suite.

use std::{error::Error, sync::Arc, time::Duration};

use egui::{
    Color32, Context, PlatformOutput, RawInput, TextureId, TextureOptions, ViewportCommand,
    ViewportId, vec2,
};
use web_time::Instant;
use winit::{
    application::ApplicationHandler,
    dpi::{LogicalPosition, LogicalSize, PhysicalSize},
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    window::{Window, WindowId},
};

use super::{WgpuRenderer, WgpuRendererOptions, WinitIntegration};

pub(super) fn run(
    event_loop: EventLoop<()>,
    options: WgpuRendererOptions,
) -> Result<(), Box<dyn Error>> {
    let mut smoke = Smoke {
        options: Some(options),
        windows: None,
        redrawn: [false; 2],
        // AppKit can deliver an initial redraw before the windows become visible to Metal.
        occluded: [cfg!(target_os = "macos"); 2],
        deadline: Instant::now() + Duration::from_secs(10),
        result: None,
    };
    event_loop.run_app(&mut smoke)?;
    smoke.result.ok_or("renderer smoke did not finish")?
}

struct Smoke {
    options: Option<WgpuRendererOptions>,
    windows: Option<[Arc<Window>; 2]>,
    redrawn: [bool; 2],
    occluded: [bool; 2],
    deadline: Instant,
    result: Option<Result<(), Box<dyn Error>>>,
}

impl ApplicationHandler for Smoke {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.windows.is_some() {
            return;
        }
        let create_window = |title, position, size| {
            event_loop
                .create_window(
                    Window::default_attributes()
                        .with_title(title)
                        .with_position(position)
                        .with_inner_size(size),
                )
                .map(Arc::new)
        };
        let main = create_window(
            "WGPU renderer smoke: main",
            LogicalPosition::new(60, 120),
            LogicalSize::new(350, 240),
        );
        let extra = create_window(
            "WGPU renderer smoke: extra",
            LogicalPosition::new(485, 120),
            LogicalSize::new(280, 210),
        );
        match (main, extra) {
            (Ok(main), Ok(extra)) => {
                main.request_redraw();
                extra.request_redraw();
                self.windows = Some([main, extra]);
                event_loop.set_control_flow(ControlFlow::WaitUntil(self.deadline));
            }
            (Err(error), _) | (_, Err(error)) => {
                self.result = Some(Err(error.into()));
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, _: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(index) = self
            .windows
            .as_ref()
            .and_then(|windows| windows.iter().position(|window| window.id() == id))
        else {
            return;
        };
        match event {
            WindowEvent::RedrawRequested => self.redrawn[index] = true,
            WindowEvent::Occluded(occluded) => self.occluded[index] = occluded,
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.result.is_some() {
            return;
        }
        if self.redrawn.into_iter().all(|ready| ready)
            && !self.occluded.contains(&true)
            && let (Some(windows), Some(options)) = (&self.windows, self.options.take())
        {
            self.result = Some(journey(event_loop, windows, options));
            event_loop.exit();
        } else if Instant::now() >= self.deadline {
            self.result = Some(Err(format!(
                "timed out waiting for both real windows; redrawn={:?}, occluded={:?}",
                self.redrawn, self.occluded
            )
            .into()));
            event_loop.exit();
        }
    }
}

fn journey(
    event_loop: &ActiveEventLoop,
    [main, extra]: &[Arc<Window>; 2],
    options: WgpuRendererOptions,
) -> Result<(), Box<dyn Error>> {
    use crate::SurfacePresentationResult::{Dropped, Presented};

    let mut renderer = pollster::block_on(WgpuRenderer::new(Arc::clone(main), options))?;
    let context = Context::default();
    let extra_viewport = ViewportId::from_hash_of("renderer smoke extra");
    let mut main_input = WinitIntegration::new(context.clone(), main, event_loop);
    let mut extra_input =
        WinitIntegration::new_for_viewport(context.clone(), extra_viewport, extra, event_loop);
    assert_eq!(extra_input.viewport_id(), extra_viewport);
    assert_eq!(extra_input.window_id(), extra.id());
    assert!(
        !extra_input
            .on_window_event(main, &WindowEvent::CloseRequested)
            .repaint
    );
    let input = extra_input.take_input(extra);
    assert_eq!(input.viewport_id, extra_viewport);
    assert!(!input.viewport().close_requested());
    let requested = extra_input.handle_output(
        extra,
        event_loop,
        PlatformOutput::default(),
        [ViewportCommand::Close],
    );
    assert!(requested.repaint && !requested.close_requested);
    assert!(!main_input.take_input(main).viewport().close_requested());
    assert!(extra_input.take_input(extra).viewport().close_requested());
    let cancelled = extra_input.handle_output(
        extra,
        event_loop,
        PlatformOutput::default(),
        [ViewportCommand::CancelClose],
    );
    assert!(!cancelled.repaint && !cancelled.close_requested);
    let mut texture = context.load_texture(
        "renderer smoke shared image",
        egui::ColorImage::filled([4, 4], Color32::RED),
        TextureOptions::NEAREST,
    );
    assert_eq!(
        frame(
            &mut renderer,
            main,
            &context,
            ViewportId::ROOT,
            Some(texture.id())
        ),
        Presented,
    );
    renderer.attach_window(Arc::clone(extra), Color32::BLACK)?;
    texture.set_partial(
        [1, 1],
        egui::ColorImage::filled([1, 1], Color32::GREEN),
        TextureOptions::LINEAR,
    );
    renderer.resize(main.id(), PhysicalSize::new(0, 0));
    assert_eq!(
        frame(
            &mut renderer,
            main,
            &context,
            ViewportId::ROOT,
            Some(texture.id())
        ),
        Dropped,
    );
    assert_eq!(
        frame(
            &mut renderer,
            extra,
            &context,
            extra_viewport,
            Some(texture.id())
        ),
        Presented,
    );
    renderer.detach_window(extra.id());
    assert_eq!(renderer.paint(extra.id(), extra, 1.0, &[]), Dropped);
    renderer.resize(main.id(), main.inner_size());
    assert_eq!(
        frame(
            &mut renderer,
            main,
            &context,
            ViewportId::ROOT,
            Some(texture.id())
        ),
        Presented,
    );
    drop(texture);
    renderer.detach_window(main.id());
    renderer.attach_window(Arc::clone(extra), Color32::BLACK)?;
    assert_eq!(
        frame(&mut renderer, extra, &context, extra_viewport, None),
        Presented
    );
    renderer.check_device_health()?;
    Ok(())
}

fn frame(
    renderer: &mut WgpuRenderer,
    window: &Arc<Window>,
    context: &Context,
    viewport_id: ViewportId,
    image: Option<TextureId>,
) -> crate::SurfacePresentationResult {
    let size = window.inner_size().to_logical::<f32>(window.scale_factor());
    let mut input = RawInput {
        viewport_id,
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            vec2(size.width, size.height),
        )),
        max_texture_side: Some(renderer.max_texture_side()),
        ..Default::default()
    };
    input
        .viewports
        .entry(viewport_id)
        .or_default()
        .native_pixels_per_point = Some(window.scale_factor() as f32);
    let output = context.run_ui(input, |ui| {
        ui.label("Shared egui texture");
        if let Some(image) = image {
            ui.image((image, vec2(64.0, 64.0)));
        }
    });
    renderer.stage_textures(output.textures_delta);
    let primitives = context.tessellate(output.shapes, output.pixels_per_point);
    renderer.paint(window.id(), window, output.pixels_per_point, &primitives)
}
