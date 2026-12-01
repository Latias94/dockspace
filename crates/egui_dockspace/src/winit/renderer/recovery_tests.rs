//! Real X11/WGPU recovery with injected acquisition results and ordinary egui input.
//!
//! The GPU uploads and presents real outputs; input is framework input, not OS mouse delivery.

use std::{collections::BTreeMap, sync::mpsc};

use dockspace_winit::RepaintScheduler;
use egui::{Color32, Context, Event, FullOutput, Pos2, RawInput, Rect, TextureHandle, Ui, vec2};
use web_time::Instant;
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop},
    platform::x11::EventLoopBuilderExtX11,
    window::WindowId,
};

use super::*;
use crate::winit::{
    AppResult, FrameControl, FrameReport, RepaintRequest, WgpuContext, WinitApp,
    frame::{HostWindow, settle_presentation, stage_output},
    host::notify_renderer_ready,
};
use crate::{
    Dockspace, DockspaceAxis, DockspaceLayout, DockspaceNode, DockspaceRootLayout,
    DockspaceSurfaceLayout, ItemId, PaneResponse, PaneView, RootId, SurfaceId,
};

const SURFACE: SurfaceId = SurfaceId::new(1);
const A: ItemId = ItemId::new(1);
const B: ItemId = ItemId::new(2);

struct Panes {
    image: Option<egui::TextureId>,
    label: &'static str,
}

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        Some(format!("Document {item}").into())
    }

    fn ui(&mut self, _: ItemId, ui: &mut Ui) -> PaneResponse {
        ui.label(self.label);
        if let Some(image) = self.image {
            ui.image((image, vec2(32.0, 32.0)));
        }
        PaneResponse::default()
    }
}

struct Journey {
    context: Context,
    dock: Dockspace,
    panes: Panes,
    window: Arc<Window>,
    renderer: WgpuRenderer,
    repaint: RepaintScheduler,
    requests: mpsc::Receiver<egui::RequestRepaintInfo>,
    started: Instant,
    frame: u32,
    origin: f32,
    tabs: BTreeMap<String, Rect>,
}

impl Journey {
    fn new(window: Arc<Window>, event_loop: &ActiveEventLoop) -> Self {
        let context = Context::default();
        context.enable_accesskit();
        context.all_styles_mut(|style| style.animation_time = 0.0);
        let (sender, requests) = mpsc::channel();
        context.set_request_repaint_callback(move |info| sender.send(info).unwrap());
        let content = DockspaceNode::equal_split(
            DockspaceAxis::Horizontal,
            [
                DockspaceNode::tabs([A, B]),
                DockspaceNode::pane(ItemId::new(3)),
            ],
        )
        .unwrap();
        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(RootId::new(1), content),
        )])
        .unwrap();
        let renderer = pollster::block_on(WgpuRenderer::new(
            Arc::clone(&window),
            gl_options(event_loop.owned_display_handle()),
        ))
        .unwrap();
        Self {
            context,
            dock: Dockspace::builder("wgpu-surface-recovery", layout)
                .build()
                .unwrap(),
            panes: Panes {
                image: None,
                label: "Original content",
            },
            window,
            renderer,
            repaint: RepaintScheduler::default(),
            requests,
            started: Instant::now(),
            frame: 0,
            origin: 0.0,
            tabs: BTreeMap::new(),
        }
    }

    fn egui_renderer(&self) -> &egui_wgpu::Renderer {
        let format = self.renderer.surfaces[&self.window.id()].config.format;
        &self.renderer.egui_renderers[&format].renderer
    }

    fn texture(&self, name: &str, color: Color32) -> TextureHandle {
        self.context.load_texture(
            name,
            egui::ColorImage::filled([4, 4], color),
            egui::TextureOptions::NEAREST,
        )
    }

    fn step(&mut self, failure: Option<DropReason>, events: Vec<Event>) {
        self.frame += 1;
        let now = self.started + Duration::from_secs(u64::from(self.frame));
        self.repaint.frame_started(now);
        let output = self
            .dock
            .run_single_surface(
                &self.context,
                RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        Pos2::new(0.0, self.origin),
                        vec2(640.0, 480.0 - self.origin),
                    )),
                    time: Some(f64::from(self.frame)),
                    events,
                    ..Default::default()
                },
                SURFACE,
                &mut self.panes,
            )
            .unwrap()
            .0;
        let (output, receipt) = output.into_parts();
        let FullOutput {
            shapes,
            pixels_per_point,
            platform_output,
            ..
        } = stage_output(output, |delta| self.renderer.stage_textures(delta)).unwrap();
        self.tabs = platform_output
            .accesskit_update
            .unwrap()
            .nodes
            .into_iter()
            .filter_map(|(_, node)| {
                if node.role() != egui::accesskit::Role::Tab {
                    return None;
                }
                let bounds = node.bounds()?;
                #[allow(clippy::cast_possible_truncation)]
                let rect = Rect::from_min_max(
                    egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
                    egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
                );
                Some((node.label()?.to_owned(), rect))
            })
            .collect();
        let primitives = self.context.tessellate(shapes, pixels_per_point);
        let id = self.window.id();
        let result = if failure == Some(DropReason::Occluded) {
            self.renderer.paint_with_acquisition(
                id,
                &self.window,
                pixels_per_point,
                &primitives,
                |_| {},
            )
        } else {
            self.renderer.paint_with_acquire(
                id,
                &self.window,
                pixels_per_point,
                &primitives,
                |surface| match failure {
                    Some(DropReason::Lost) => wgpu::CurrentSurfaceTexture::Lost,
                    Some(DropReason::Outdated) => wgpu::CurrentSurfaceTexture::Outdated,
                    Some(DropReason::TimedOut) => wgpu::CurrentSurfaceTexture::Timeout,
                    Some(other) => panic!("unsupported injected fault: {other:?}"),
                    None => surface.get_current_texture(),
                },
            )
        };
        assert_eq!(self.renderer.drop_reason(id), failure);
        assert_eq!(
            result,
            if failure.is_some() {
                SurfacePresentationResult::Dropped
            } else {
                SurfacePresentationResult::Presented
            }
        );
        settle_presentation(&self.renderer, id, receipt, result, &mut self.repaint, now);
        for info in self.requests.try_iter() {
            let request = RepaintRequest::new(info, now).unwrap();
            if request.is_current(&self.context) {
                self.repaint.request(request.deadline());
            }
        }
        if let Some(reason) = failure {
            let pacing = reason.repaint_pacing();
            let delay = pacing.backoff.unwrap();
            assert_eq!(
                self.renderer.repaint_delay(id),
                pacing.auto_retry.then_some(delay)
            );
            if pacing.auto_retry {
                assert_eq!(self.repaint.deadline(), Some(now + delay));
            } else {
                assert!(
                    self.repaint
                        .deadline()
                        .is_none_or(|deadline| deadline >= now + delay)
                );
            }
            assert!(!self.repaint.take_due(now));
        }
    }

    fn selected(&self) -> ItemId {
        if self.dock.view().item(A).unwrap().is_active() {
            A
        } else {
            assert!(self.dock.view().item(B).unwrap().is_active());
            B
        }
    }

    fn click(&mut self, position: Pos2) {
        self.step(None, vec![Event::PointerMoved(position)]);
        self.step(None, vec![button(position, true)]);
        self.step(None, vec![button(position, false)]);
    }
}

fn gl_options(display: OwnedDisplayHandle) -> WgpuRendererOptions {
    let mut options = WgpuRendererOptions::new(display);
    options.backends = wgpu::Backends::GL;
    options.clear_color = Color32::BLACK;
    options
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

fn journey(window: Arc<Window>, event_loop: &ActiveEventLoop) {
    let mut test = Journey::new(window, event_loop);
    let obsolete = test.texture("texture-to-retire", Color32::BLUE);
    let obsolete_id = obsolete.id();
    for _ in 0..4 {
        test.step(None, Vec::new());
    }
    assert!(test.egui_renderer().texture(&obsolete_id).is_some());
    test.click(test.tabs["Document 2"].center());
    assert_eq!(
        test.selected(),
        B,
        "normal presented input works before the faults"
    );

    let mut retained = test.texture("retained-updates", Color32::RED);
    test.panes.image = Some(retained.id());
    test.panes.label = "New glyphs: Ω λ";
    test.origin = 80.0;
    let version = test.dock.version();
    test.step(Some(DropReason::Lost), Vec::new());
    let id = test.window.id();
    assert!(test.renderer.surfaces[&id].surface.is_none());
    assert!(test.egui_renderer().texture(&retained.id()).is_none());
    assert_eq!(
        test.renderer.textures.pending_textures.set[&retained.id()].len(),
        1
    );
    let position = test.tabs["Document 1"].center();
    assert!(position.y > test.origin);
    test.step(Some(DropReason::Occluded), Vec::new());
    assert!(
        test.renderer.surfaces[&id].surface.is_some(),
        "surface recreation must succeed before entering a host acquisition scope"
    );

    retained.set_partial(
        [1, 2],
        egui::ColorImage::filled([1, 1], Color32::GREEN),
        egui::TextureOptions::LINEAR,
    );
    drop(obsolete);
    test.step(
        Some(DropReason::TimedOut),
        vec![Event::PointerMoved(position), button(position, true)],
    );
    test.step(Some(DropReason::Outdated), vec![button(position, false)]);
    assert_eq!(
        test.selected(),
        B,
        "unpresented coordinates cannot select another tab"
    );
    assert_eq!(test.dock.version(), version);
    assert!(!test.dock.has_active_gesture());
    assert!(test.egui_renderer().texture(&retained.id()).is_none());
    assert!(test.egui_renderer().texture(&obsolete_id).is_some());
    let pending = &test.renderer.textures.pending_textures;
    assert_eq!(pending.set[&retained.id()].len(), 2);
    assert_eq!(pending.set[&retained.id()][0].pos, None);
    assert_eq!(pending.set[&retained.id()][1].pos, Some([1, 2]));
    assert!(pending.free.contains(&obsolete_id));
    assert!(
        pending.set.contains_key(&egui::TextureId::Managed(0)),
        "new glyphs retain their real font-atlas delta"
    );

    test.step(None, Vec::new());
    assert!(test.renderer.textures.pending_textures.is_empty());
    let uploaded = test.egui_renderer().texture(&retained.id()).unwrap();
    assert_eq!(
        uploaded.options,
        Some(egui::TextureOptions::LINEAR),
        "the partial update must reach the real renderer after the full upload"
    );
    let texture = uploaded.texture.as_ref().unwrap();
    assert_eq!(
        (texture.width(), texture.height()),
        (4, 4),
        "a partial update must retain the full texture's dimensions"
    );
    assert!(test.egui_renderer().texture(&obsolete_id).is_none());

    // A second format joins after the delta stream became partial and after a free.
    let new_format = if test.renderer.surfaces[&id].config.format == wgpu::TextureFormat::Rgba8Unorm
    {
        wgpu::TextureFormat::Bgra8Unorm
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    test.renderer.with_egui_renderer_mut(new_format, |_| {});
    let other = &test.renderer.egui_renderers[&new_format].renderer;
    assert!(other.texture(&egui::TextureId::Managed(0)).is_none());
    assert!(other.texture(&retained.id()).is_none());

    retained.set_partial(
        [0, 0],
        egui::ColorImage::filled([1, 1], Color32::WHITE),
        egui::TextureOptions::NEAREST,
    );
    test.step(None, Vec::new());
    assert!(
        test.renderer.egui_renderers[&new_format]
            .renderer
            .texture(&retained.id())
            .is_none(),
        "a format without a drawable has not synchronized its textures"
    );

    let state = test.renderer.surfaces.get_mut(&id).unwrap();
    state.config.format = new_format;
    state.config.view_formats = vec![new_format];
    state.needs_reconfigure = true;
    test.step(None, Vec::new());
    let other = test.egui_renderer();
    assert!(other.texture(&egui::TextureId::Managed(0)).is_some());
    assert!(other.texture(&obsolete_id).is_none());
    let uploaded = other.texture(&retained.id()).unwrap();
    let texture = uploaded.texture.as_ref().unwrap();
    assert_eq!((texture.width(), texture.height()), (4, 4));
    assert_eq!(uploaded.options, Some(egui::TextureOptions::NEAREST));

    retained.set_partial(
        [0, 0],
        egui::ColorImage::filled([1, 1], Color32::WHITE),
        egui::TextureOptions::LINEAR,
    );
    test.step(None, Vec::new());
    for entry in test.renderer.egui_renderers.values() {
        assert_eq!(
            entry.renderer.texture(&retained.id()).unwrap().options,
            Some(egui::TextureOptions::LINEAR),
        );
    }
    test.click(test.tabs["Document 1"].center());
    assert_eq!(
        test.selected(),
        A,
        "freshly presented input works after recovery"
    );
    test.step(None, vec![Event::PointerGone]);
    for _ in 0..8 {
        test.step(None, Vec::new());
    }
    assert_eq!(
        test.repaint.deadline(),
        None,
        "settled recovery must not leave a polling loop"
    );
    test.panes.image = None;
    let retained_id = retained.id();
    drop(retained);
    test.step(None, Vec::new());
    assert!(test.renderer.textures.pending_textures.is_empty());
    for entry in test.renderer.egui_renderers.values() {
        assert!(entry.renderer.texture(&retained_id).is_none());
    }
}

#[test]
#[ignore = "requires X11, a window manager and a software-capable WGPU backend"]
fn real_wgpu_surface_recovery_retains_textures_and_restores_presented_input() {
    run_in_x11_window(journey);
}

fn run_in_x11_window(journey: fn(Arc<Window>, &ActiveEventLoop)) {
    struct App {
        window: Option<Arc<Window>>,
        completed: bool,
        journey: fn(Arc<Window>, &ActiveEventLoop),
    }

    impl ApplicationHandler for App {
        fn resumed(&mut self, event_loop: &ActiveEventLoop) {
            let window = Arc::new(
                event_loop
                    .create_window(
                        Window::default_attributes()
                            .with_title("Dockspace surface recovery")
                            .with_inner_size(winit::dpi::PhysicalSize::new(640, 480)),
                    )
                    .unwrap(),
            );
            window.request_redraw();
            self.window = Some(window);
        }

        fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
            if matches!(event, WindowEvent::RedrawRequested) && !self.completed {
                (self.journey)(Arc::clone(self.window.as_ref().unwrap()), event_loop);
                self.completed = true;
                event_loop.exit();
            }
        }
    }

    let event_loop = EventLoop::builder()
        .with_x11()
        .with_any_thread(true)
        .build()
        .unwrap();
    let mut app = App {
        window: None,
        completed: false,
        journey,
    };
    event_loop.run_app(&mut app).unwrap();
    assert!(app.completed);
}

#[test]
#[ignore = "requires X11, a window manager and a software-capable WGPU backend"]
fn real_wgpu_surface_recovery_reinstalls_application_resources_before_update() {
    struct App {
        dock: Dockspace,
        panes: Panes,
        expected_format: wgpu::TextureFormat,
        installed_formats: Vec<wgpu::TextureFormat>,
        backend_notifications: usize,
        presented: usize,
    }

    impl WinitApp for App {
        fn renderer_backend_ready(&mut self, _: &'static str) {
            self.backend_notifications += 1;
        }

        fn on_renderer_ready(&mut self, gpu: &mut WgpuContext<'_>) -> AppResult<()> {
            let format = gpu.surface_format();
            self.installed_formats.push(format);
            gpu.callback_resources().insert(format);
            let texture = gpu.device().create_texture(&wgpu::TextureDescriptor {
                label: Some("application image"),
                size: wgpu::Extent3d {
                    width: 4,
                    height: 4,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
            self.panes.image = Some(gpu.register_native_texture(&view, wgpu::FilterMode::Nearest));
            Ok(())
        }

        fn update(
            &mut self,
            context: &Context,
            input: RawInput,
        ) -> AppResult<crate::DockspaceOutput> {
            assert_eq!(
                self.installed_formats.last(),
                Some(&self.expected_format),
                "update must see resources for the recreated surface format"
            );
            let (output, _) =
                self.dock
                    .run_single_surface(context, input, SURFACE, &mut self.panes)?;
            Ok(output)
        }

        fn frame_finished(&mut self, frame: FrameReport<'_>) -> AppResult<FrameControl> {
            assert_eq!(frame.presentation, SurfacePresentationResult::Presented);
            self.presented += 1;
            Ok(FrameControl::Continue)
        }
    }

    run_in_x11_window(|window, event_loop| {
        let context = Context::default();
        let mut renderer = pollster::block_on(WgpuRenderer::new(
            Arc::clone(&window),
            gl_options(event_loop.owned_display_handle()),
        ))
        .unwrap();
        let id = window.id();
        let format = renderer.surface_format(id).unwrap();
        // Simulate a lost surface whose old renderable format is unavailable
        // from the replacement's real GLES surface capabilities.
        let previous_format = wgpu::TextureFormat::Rgb10a2Unorm;
        let state = renderer.surfaces.get_mut(&id).unwrap();
        assert!(
            !state
                .surface
                .take()
                .unwrap()
                .get_capabilities(&renderer.adapter)
                .formats
                .contains(&previous_format)
        );
        state.config.format = previous_format;

        let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            SURFACE,
            DockspaceRootLayout::new(RootId::new(1), DockspaceNode::pane(A)),
        )])
        .unwrap();
        let mut app = App {
            dock: Dockspace::builder("wgpu-format-recovery", layout)
                .build()
                .unwrap(),
            panes: Panes {
                image: None,
                label: "Format recovery",
            },
            expected_format: format,
            installed_formats: Vec::new(),
            backend_notifications: 0,
            presented: 0,
        };
        notify_renderer_ready(&mut app, &mut renderer, id).unwrap();
        let mut integration = WinitIntegration::new(context.clone(), &window, event_loop);
        integration.set_max_texture_side(renderer.max_texture_side());
        let mut host = HostWindow {
            renderer,
            integration,
            window,
        };
        let mut repaint = RepaintScheduler::default();
        for _ in 0..2 {
            host.render(event_loop, &context, &mut app, &mut repaint)
                .unwrap();
        }
        assert_eq!(app.installed_formats, [previous_format, format]);
        assert_eq!(app.backend_notifications, 1);
        assert_eq!(app.presented, 2);
        host.renderer.with_egui_renderer_mut(format, |renderer| {
            assert_eq!(
                renderer.callback_resources.get::<wgpu::TextureFormat>(),
                Some(&format)
            );
            assert!(renderer.texture(&app.panes.image.unwrap()).is_some());
        });
    });
}

#[test]
#[ignore = "requires X11, a window manager and a software-capable WGPU backend"]
fn real_wgpu_surface_recovery_isolates_windows_with_shared_textures() {
    let event_loop = EventLoop::builder()
        .with_x11()
        .with_any_thread(true)
        .build()
        .unwrap();
    let options = gl_options(event_loop.owned_display_handle());
    super::multi_window_smoke::run(event_loop, options).unwrap();
}
