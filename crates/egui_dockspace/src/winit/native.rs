//! Complete-output single-window hosting with official winit and WGPU.

use std::{sync::Arc, time::Duration};

use web_time::Instant;

use dockspace_winit::RepaintScheduler;
use egui::Context;
use egui_wgpu::wgpu;
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop, EventLoopBuilder, EventLoopProxy},
    window::{Window, WindowAttributes, WindowId},
};

use super::{
    FrameControl, RepaintRequest, WgpuRenderer, WgpuRendererOptions, WinitApp, WinitError,
    WinitIntegration,
    frame::{
        HostWindow, WindowUpdate, process_window_event, request_current_root_repaint,
        schedule_repaint, set_repaint_wait,
    },
    host::notify_renderer_ready,
    renderer::RendererSettings,
};

const HIDDEN_REPAINT_INTERVAL: Duration = Duration::from_millis(250);

fn needs_direct_update(window: &Window) -> bool {
    window.is_visible() == Some(false)
        // Runtime minimized-state queries can deadlock on macOS. Windows needs
        // this fallback because hidden/minimized windows may never receive RedrawRequested.
        || (cfg!(target_os = "windows") && window.is_minimized() == Some(true))
}

/// Configuration for one application-owned desktop window.
pub struct NativeOptions {
    /// Native title, initial dimensions, decorations, and other winit attributes.
    pub window: WindowAttributes,
    /// Background under the complete egui output.
    pub clear_color: egui::Color32,
    /// Configures the winit event loop before it is built.
    pub configure_event_loop: Option<Box<EventLoopBuilderHook>>,
}

/// Configures the desktop runner's event loop, including winit platform extensions.
pub type EventLoopBuilderHook = dyn FnOnce(&mut EventLoopBuilder<WinitEvent>);

impl Default for NativeOptions {
    fn default() -> Self {
        Self {
            window: WindowAttributes::default()
                .with_title("Dockspace")
                .with_inner_size(winit::dpi::LogicalSize::new(1100.0, 760.0)),
            clear_color: egui::Color32::from_rgb(24, 26, 30),
            configure_event_loop: None,
        }
    }
}

impl NativeOptions {
    /// Sets the window title.
    #[must_use]
    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        self.window = self.window.with_title(title);
        self
    }

    /// Sets the initial client width and height in logical points.
    #[must_use]
    pub fn with_inner_size(mut self, width: f32, height: f32) -> Self {
        self.window = self
            .window
            .with_inner_size(winit::dpi::LogicalSize::new(width, height));
        self
    }

    /// Configures required device features for [`run_native_with_renderer`].
    #[must_use]
    pub fn with_required_features(self, features: wgpu::Features) -> NativeRunnerOptions {
        NativeRunnerOptions::from(self).with_required_features(features)
    }

    /// Configures required device limits for [`run_native_with_renderer`].
    #[must_use]
    pub fn with_required_limits(self, limits: wgpu::Limits) -> NativeRunnerOptions {
        NativeRunnerOptions::from(self).with_required_limits(limits)
    }

    /// Configures the present mode for [`run_native_with_renderer`].
    #[must_use]
    pub fn with_present_mode(self, mode: wgpu::PresentMode) -> NativeRunnerOptions {
        NativeRunnerOptions::from(self).with_present_mode(mode)
    }

    /// Configures the egui render pass for [`run_native_with_renderer`].
    #[must_use]
    pub fn with_renderer_options(self, options: egui_wgpu::RendererOptions) -> NativeRunnerOptions {
        NativeRunnerOptions::from(self).with_renderer_options(options)
    }
}

/// Desktop window options with custom GPU configuration.
///
/// Set the window attributes with [`NativeOptions`] before adding GPU options,
/// then launch with [`run_native_with_renderer`].
pub struct NativeRunnerOptions {
    native: NativeOptions,
    settings: RendererSettings,
}

impl From<NativeOptions> for NativeRunnerOptions {
    fn from(native: NativeOptions) -> Self {
        Self {
            native,
            settings: RendererSettings::default(),
        }
    }
}

impl NativeRunnerOptions {
    /// Requests these GPU device features on startup.
    #[must_use]
    pub fn with_required_features(mut self, features: wgpu::Features) -> Self {
        self.settings.required_features = features;
        self
    }

    /// Requests these GPU device limits instead of choosing defaults.
    #[must_use]
    pub fn with_required_limits(mut self, limits: wgpu::Limits) -> Self {
        self.settings.required_limits = Some(limits);
        self
    }

    /// Chooses the presentation mode for the desktop window.
    #[must_use]
    pub fn with_present_mode(mut self, mode: wgpu::PresentMode) -> Self {
        self.settings.present_mode = mode;
        self
    }

    /// Sets the egui renderer options, including multisampling and depth/stencil.
    #[must_use]
    pub fn with_renderer_options(mut self, options: egui_wgpu::RendererOptions) -> Self {
        self.settings.renderer_options = options;
        self
    }
}

/// Runs a desktop application in one OS window using official winit and WGPU.
///
/// Configure fonts and theme on `context` before calling. Panes may float inside
/// the window; separate OS viewports require a different host. Close requests
/// reach the root egui viewport and may be rejected with `ViewportCommand::CancelClose`.
/// The renderer reports Presented only after submitting and presenting the exact
/// complete output. Failed acquisitions report Dropped and retain texture updates.
/// Adapter selection respects `WGPU_BACKEND`, `WGPU_ADAPTER_NAME`, and
/// `WGPU_POWER_PREF`, retries with a software fallback adapter when needed, clamps
/// oversized surfaces to `max_texture_dimension_2d`, and reports runtime GPU loss
/// through [`WinitError::DeviceLost`]. Surface recovery is paced, and
/// hidden-window updates run only when requested. Those updates still process
/// close and visibility commands on platforms which withhold redraw events for
/// hidden windows.
/// Use [`NativeOptions::configure_event_loop`] to set winit platform options before startup.
///
/// Applications selected at runtime can be passed as borrowed trait objects:
///
/// ```no_run
/// use egui_dockspace::winit::{WinitApp, WinitError, NativeOptions, run_native};
///
/// fn launch(app: &mut dyn WinitApp) -> Result<(), WinitError> {
///     let context = egui::Context::default();
///     run_native(NativeOptions::default(), context, app)
/// }
/// ```
///
/// # Errors
///
/// Returns startup failures, application callback failures, unsupported output,
/// or an event-loop failure. Call this on the platform's event-loop thread.
pub fn run_native(
    options: NativeOptions,
    context: Context,
    app: &mut (impl WinitApp + ?Sized),
) -> Result<(), WinitError> {
    run_native_with_renderer(options.into(), context, app)
}

/// Runs the desktop host with explicit GPU requirements and render pass options.
///
/// The [`WinitApp::on_renderer_ready`] hook receives the initialized resources
/// before the first application update. See [`run_native`] for runner behavior.
///
/// # Errors
///
/// Returns the same errors as [`run_native`], including renderer initialization
/// errors when the adapter or surface cannot honor the GPU options.
pub fn run_native_with_renderer(
    options: NativeRunnerOptions,
    context: Context,
    app: &mut (impl WinitApp + ?Sized),
) -> Result<(), WinitError> {
    let NativeRunnerOptions {
        native: mut options,
        settings,
    } = options;
    let mut builder = EventLoop::<WinitEvent>::with_user_event();
    if let Some(configure) = options.configure_event_loop.take() {
        configure(&mut builder);
    }
    let event_loop = builder.build()?;
    let mut runner = Runner {
        proxy: event_loop.create_proxy(),
        context,
        options,
        renderer_settings: settings,
        app,
        window: None,
        repaint: RepaintScheduler::default(),
        failure: None,
    };
    event_loop.run_app(&mut runner)?;
    runner.failure.map_or(Ok(()), Err)
}

/// Opaque event payload used by the desktop runner's winit event loop.
pub struct WinitEvent(UserEvent);

enum UserEvent {
    Repaint(RepaintRequest),
    DeviceLost(String),
    #[cfg(feature = "accesskit")]
    AccessKit(egui_winit::accesskit_winit::Event),
}

#[cfg(feature = "accesskit")]
impl From<egui_winit::accesskit_winit::Event> for WinitEvent {
    fn from(event: egui_winit::accesskit_winit::Event) -> Self {
        Self(UserEvent::AccessKit(event))
    }
}

struct Runner<'app, A: ?Sized> {
    proxy: EventLoopProxy<WinitEvent>,
    context: Context,
    options: NativeOptions,
    renderer_settings: RendererSettings,
    app: &'app mut A,
    window: Option<HostWindow>,
    repaint: RepaintScheduler,
    failure: Option<WinitError>,
}

impl<A: WinitApp + ?Sized> Runner<'_, A> {
    fn open(&mut self, event_loop: &ActiveEventLoop) -> Result<(), WinitError> {
        if self.window.is_some() {
            self.repaint.resume();
            self.repaint.request(Instant::now());
            return Ok(());
        }
        // Accessibility must attach before the window has ever been shown.
        let window =
            Arc::new(event_loop.create_window(self.options.window.clone().with_visible(false))?);
        let lost_proxy = self.proxy.clone();
        let mut options = WgpuRendererOptions::new(event_loop.owned_display_handle());
        options.clear_color = self.options.clear_color;
        options.settings = self.renderer_settings.clone();
        let options = options.with_device_lost_callback(move |reason| {
            let _ = lost_proxy.send_event(WinitEvent(UserEvent::DeviceLost(reason)));
        });
        let mut renderer = pollster::block_on(WgpuRenderer::new(Arc::clone(&window), options))?;
        let mut integration = WinitIntegration::new(self.context.clone(), &window, event_loop);
        #[cfg(feature = "accesskit")]
        integration.init_accesskit(event_loop, &window, self.proxy.clone());
        integration.set_max_texture_side(renderer.max_texture_side());
        let proxy = self.proxy.clone();
        self.context.set_request_repaint_callback(move |request| {
            // Capture the deadline when requested, so queueing cannot restart its delay.
            if let Some(request) = RepaintRequest::new(request, Instant::now()) {
                let _ = proxy.send_event(WinitEvent(UserEvent::Repaint(request)));
            }
        });
        notify_renderer_ready(self.app, &mut renderer, window.id())?;
        window.set_visible(self.options.window.visible);
        if self.options.window.visible && self.options.window.active {
            window.focus_window();
        }
        self.window = Some(HostWindow {
            renderer,
            integration,
            window,
        });
        self.repaint.request(Instant::now());
        Ok(())
    }

    fn render(&mut self, event_loop: &ActiveEventLoop) -> Result<FrameControl, WinitError> {
        let Some(state) = &mut self.window else {
            return Ok(FrameControl::Continue);
        };
        state.render(event_loop, &self.context, self.app, &mut self.repaint)
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: WinitError) {
        self.failure = Some(error);
        event_loop.exit();
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        match self.render(event_loop) {
            Ok(FrameControl::Exit) => {
                event_loop.exit();
                return;
            }
            Ok(FrameControl::Repaint) => self.repaint.request(Instant::now()),
            Ok(FrameControl::Continue) => {}
            Err(error) => {
                self.fail(event_loop, error);
                return;
            }
        }
        if let Some(state) = &self.window
            && let Some(reason) = state.renderer.device_lost_reason()
        {
            let backend = state.renderer.backend_name();
            self.fail(event_loop, WinitError::DeviceLost { backend, reason });
            return;
        }
        if self
            .window
            .as_ref()
            .is_some_and(|state| needs_direct_update(&state.window))
        {
            // An application can still close or show a hidden window. Throttle
            // only requested work; an idle window needs no background polling.
            self.repaint
                .defer_until(Instant::now() + HIDDEN_REPAINT_INTERVAL);
        }
    }

    fn schedule(&mut self, event_loop: &ActiveEventLoop) {
        let window = self.window.as_ref().map(|state| state.window.as_ref());
        if schedule_repaint(event_loop, window, &mut self.repaint, needs_direct_update) {
            self.redraw(event_loop);
            set_repaint_wait(event_loop, self.repaint.deadline());
        }
    }
}

impl<A: WinitApp + ?Sized> ApplicationHandler<WinitEvent> for Runner<'_, A> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Err(error) = self.open(event_loop) {
            self.fail(event_loop, error);
        }
        self.schedule(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(state) = &mut self.window else {
            return;
        };
        match process_window_event(
            &state.window,
            &mut state.integration,
            id,
            &event,
            &mut self.repaint,
        ) {
            WindowUpdate::Ignored => return,
            WindowUpdate::Destroyed => event_loop.exit(),
            WindowUpdate::Redraw => self.redraw(event_loop),
            WindowUpdate::Input => {
                if let WindowEvent::Resized(size) = event {
                    state.renderer.resize(id, size);
                }
            }
        }
        self.schedule(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: WinitEvent) {
        match event.0 {
            UserEvent::Repaint(request) => {
                request_current_root_repaint(request, &self.context, &mut self.repaint);
            }
            UserEvent::DeviceLost(reason) => {
                let backend = self
                    .window
                    .as_ref()
                    .map_or("WGPU", |state| state.renderer.backend_name());
                self.fail(event_loop, WinitError::DeviceLost { backend, reason });
                return;
            }
            #[cfg(feature = "accesskit")]
            UserEvent::AccessKit(event) => {
                if let Some(state) = &mut self.window {
                    if state
                        .integration
                        .on_accesskit_event(&state.window, &event)
                        .repaint
                    {
                        self.repaint.resume();
                        self.repaint.request(Instant::now());
                    }
                }
            }
        }
        self.schedule(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.schedule(event_loop);
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.window = None;
    }
}
