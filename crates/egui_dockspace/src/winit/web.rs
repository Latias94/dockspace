//! Browser startup and asynchronous GPU initialization for a single canvas.

use std::{
    cell::{Cell, OnceCell, RefCell},
    pin::pin,
    rc::Rc,
    sync::Arc,
};

use dockspace_winit::RepaintScheduler;
use egui::Context;
use egui_wgpu::wgpu;
use futures_util::future::{AbortHandle, Abortable, Either, select};
use gloo_timers::future::TimeoutFuture;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{Event, HtmlCanvasElement, WebGl2RenderingContext, WebGlContextAttributes};
use web_time::Instant;
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy, OwnedDisplayHandle},
    platform::web::{EventLoopExtWebSys, WindowAttributesExtWebSys},
    window::{Window, WindowAttributes, WindowId},
};

use super::{
    FrameControl, RepaintRequest, WgpuRendererOptions, WinitApp, WinitError, WinitIntegration,
    frame::{
        HostWindow, WindowUpdate, process_window_event, request_current_root_repaint,
        schedule_repaint,
    },
    host::notify_renderer_ready,
    renderer::{DropReason, RendererInitError, Textures, WgpuRenderer},
};

const WEBGPU_INIT_TIMEOUT_SECONDS: u32 = 5;
const WEBGL_INIT_TIMEOUT_SECONDS: u32 = 10;
const MAX_INITIAL_PRESENT_FAILURES: u8 = 3;

/// Configuration for one application-owned browser canvas.
///
/// Insert the canvas into the document before starting the host. Its CSS size
/// determines the available space; winit maintains its physical-pixel backing
/// size. Put borders and padding on a containing element, rather than the canvas.
#[derive(Clone)]
pub struct WebOptions {
    /// Canvas used for input and WGPU presentation.
    pub canvas: HtmlCanvasElement,
    /// Background under the complete egui output.
    pub clear_color: egui::Color32,
    /// Graphics backend selection and fallback policy.
    pub renderer: WebRenderer,
}

/// Browser graphics selection for a complete-output host.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WebRenderer {
    /// Use WebGL2 directly on non-secure origins; on HTTPS/localhost try WebGPU
    /// first and fall back to WebGL2 (replacing the canvas if already claimed)
    /// if initialization fails, takes over five seconds, loses its device before
    /// the first frame, or cannot present the first frame.
    #[default]
    Auto,
    /// Use WebGL2 directly, including when the browser advertises WebGPU.
    WebGl,
}

impl WebOptions {
    /// Uses an existing canvas with the default dark clear color.
    #[must_use]
    pub fn new(canvas: HtmlCanvasElement) -> Self {
        Self {
            canvas,
            clear_color: egui::Color32::from_rgb(24, 26, 30),
            renderer: WebRenderer::Auto,
        }
    }
}

enum InitOutcome {
    Ready(WgpuRenderer),
    RetryWebGlOnFreshCanvas(WinitError),
    AwaitWebGlRestore,
    Failed(WinitError),
}

enum BackendInitError {
    SoftwareFallbackWebGpu,
    Winit(WinitError),
}

fn is_secure_browser_context() -> bool {
    web_sys::window().is_some_and(|window| window.is_secure_context())
}

async fn initialize_renderer(
    display: OwnedDisplayHandle,
    window: Arc<Window>,
    clear_color: egui::Color32,
    renderer: WebRenderer,
    webgl: &WebGlContext,
    generation: u64,
    proxy: EventLoopProxy<UserEvent>,
) -> InitOutcome {
    if renderer == WebRenderer::Auto {
        if is_secure_browser_context() {
            let canvas_claimed = Cell::new(false);
            match initialize_backend(
                display.clone(),
                Arc::clone(&window),
                clear_color,
                wgpu::Backends::BROWSER_WEBGPU,
                "WebGPU",
                WEBGPU_INIT_TIMEOUT_SECONDS,
                true,
                &canvas_claimed,
                generation,
                proxy.clone(),
            )
            .await
            {
                Ok(renderer) => return InitOutcome::Ready(renderer),
                Err(BackendInitError::SoftwareFallbackWebGpu) => {
                    web_sys::console::warn_1(
                        &"WebGPU returned a software fallback adapter. Trying WebGL2 instead."
                            .into(),
                    );
                }
                Err(BackendInitError::Winit(error)) => {
                    if canvas_claimed.get() {
                        web_sys::console::warn_1(
                            &format!("{error}. Replacing canvas to fall back to WebGL2 cleanly.")
                                .into(),
                        );
                        return InitOutcome::RetryWebGlOnFreshCanvas(error);
                    }
                    web_sys::console::warn_1(&format!("{error}. Trying WebGL2 instead.").into());
                }
            }
        } else {
            web_sys::console::info_1(
                &"WebGPU requires a secure context (HTTPS or localhost). Using WebGL2.".into(),
            );
        }
    }
    webgl.acquire();
    if webgl.observe().lost {
        return InitOutcome::AwaitWebGlRestore;
    }
    let canvas_claimed = Cell::new(false);
    match initialize_backend(
        display,
        window,
        clear_color,
        wgpu::Backends::GL,
        "WebGL2",
        WEBGL_INIT_TIMEOUT_SECONDS,
        false,
        &canvas_claimed,
        generation,
        proxy,
    )
    .await
    {
        Ok(renderer) => InitOutcome::Ready(renderer),
        Err(BackendInitError::Winit(error)) => InitOutcome::Failed(error),
        Err(BackendInitError::SoftwareFallbackWebGpu) => {
            unreachable!("WebGL2 never rejects software WebGPU adapters")
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn initialize_backend(
    display: OwnedDisplayHandle,
    window: Arc<Window>,
    clear_color: egui::Color32,
    backends: wgpu::Backends,
    backend: &'static str,
    timeout_seconds: u32,
    reject_software_webgpu: bool,
    canvas_claimed: &Cell<bool>,
    generation: u64,
    proxy: EventLoopProxy<UserEvent>,
) -> Result<WgpuRenderer, BackendInitError> {
    let mut options = WgpuRendererOptions::new(display);
    options.clear_color = clear_color;
    options.backends = backends;
    let options = options.with_device_lost_callback(move |reason| {
        let _ = proxy.send_event(UserEvent::DeviceLost { generation, reason });
    });
    let initialization =
        WgpuRenderer::new_with_canvas_hook(window, options, reject_software_webgpu, || {
            canvas_claimed.set(true)
        });
    match select(
        pin!(initialization),
        pin!(TimeoutFuture::new(timeout_seconds * 1_000)),
    )
    .await
    {
        Either::Left((Ok(renderer), _)) => {
            web_sys::console::info_1(&format!("Dockspace renderer initialized: {backend}").into());
            Ok(renderer)
        }
        Either::Left((Err(RendererInitError::SoftwareFallbackWebGpu), _)) => {
            Err(BackendInitError::SoftwareFallbackWebGpu)
        }
        Either::Left((Err(RendererInitError::Wgpu(error)), _)) => {
            Err(BackendInitError::Winit(error.into()))
        }
        Either::Right(((), _)) => Err(BackendInitError::Winit(WinitError::RendererTimeout {
            backend,
            timeout_seconds,
        })),
    }
}

#[derive(Clone, Copy, Default)]
struct WebGlContextStatus {
    loss_epoch: u64,
    lost: bool,
}

struct WebGlContext {
    canvas: HtmlCanvasElement,
    handle: OnceCell<WebGl2RenderingContext>,
    status: Cell<WebGlContextStatus>,
}

impl WebGlContext {
    fn acquire(&self) {
        if self.handle.get().is_some() {
            return;
        }
        // Match the attributes used by wgpu's WebGL2 canvas surface. Adapter
        // discovery assumes a live context, so check it before handing off.
        let attributes = WebGlContextAttributes::new();
        attributes.set_antialias(false);
        if let Ok(Some(handle)) = self
            .canvas
            .get_context_with_context_options("webgl2", &attributes)
            && let Ok(handle) = handle.dyn_into()
        {
            let _ = self.handle.set(handle);
        }
    }

    fn observe(&self) -> WebGlContextStatus {
        let mut status = self.status.get();
        if let Some(handle) = self.handle.get() {
            let lost = handle.is_context_lost();
            if lost && !status.lost {
                status.loss_epoch += 1;
            }
            status.lost = lost;
            self.status.set(status);
        }
        status
    }
}

struct WebGlContextGuard {
    context: Rc<WebGlContext>,
    lost: Closure<dyn FnMut(Event)>,
    restored: Closure<dyn FnMut(Event)>,
}

impl WebGlContextGuard {
    fn attach(
        canvas: HtmlCanvasElement,
        window: WindowId,
        proxy: EventLoopProxy<UserEvent>,
    ) -> Self {
        let context = Rc::new(WebGlContext {
            canvas,
            handle: OnceCell::new(),
            status: Cell::default(),
        });
        let lost_context = Rc::clone(&context);
        let lost_proxy = proxy.clone();
        let lost = Closure::<dyn FnMut(Event)>::new(move |event: Event| {
            event.prevent_default();
            lost_context.observe();
            let _ = lost_proxy.send_event(UserEvent::WebGlContextChanged(window));
        });
        let restored_context = Rc::clone(&context);
        let restored = Closure::<dyn FnMut(Event)>::new(move |_: Event| {
            restored_context.observe();
            let _ = proxy.send_event(UserEvent::WebGlContextChanged(window));
        });
        let guard = Self {
            context,
            lost,
            restored,
        };
        let canvas = &guard.context.canvas;
        let _ = canvas.add_event_listener_with_callback(
            "webglcontextlost",
            guard.lost.as_ref().unchecked_ref(),
        );
        let _ = canvas.add_event_listener_with_callback(
            "webglcontextrestored",
            guard.restored.as_ref().unchecked_ref(),
        );
        guard
    }
}

impl Drop for WebGlContextGuard {
    fn drop(&mut self) {
        let canvas = &self.context.canvas;
        let _ = canvas.remove_event_listener_with_callback(
            "webglcontextlost",
            self.lost.as_ref().unchecked_ref(),
        );
        let _ = canvas.remove_event_listener_with_callback(
            "webglcontextrestored",
            self.restored.as_ref().unchecked_ref(),
        );
    }
}

fn replace_canvas_in_dom(old: &HtmlCanvasElement) -> Option<HtmlCanvasElement> {
    let parent = old.parent_node()?;
    let cloned = old.clone_node_with_deep(true).ok()?;
    let fresh = cloned.dyn_into::<HtmlCanvasElement>().ok()?;
    let _ = fresh.remove_attribute("width");
    let _ = fresh.remove_attribute("height");
    parent.replace_child(&fresh, old).ok()?;
    Some(fresh)
}

/// Starts a complete-output application in one browser canvas.
///
/// The host takes ownership of `app` and returns after installing browser event
/// dispatch. GPU initialization is asynchronous: window input accumulates until
/// the renderer is ready, and no docking output is produced before that point.
///
/// The same frame pipeline as the desktop host reports Presented only after
/// submitting and presenting that exact output. Panes may float inside the
/// canvas; additional viewports and browser windows are unsupported.
/// First-frame WebGPU fallback keeps the context and its staged and live textures
/// when the canvas is replaced for WebGL2. If the browser loses and restores a
/// WebGL2 context, rendering pauses and resumes on the same canvas with the
/// existing application state and textures.
///
/// `on_error` receives asynchronous initialization, recovery, frame, and device
/// failures before the event loop exits. Configure fonts and theme on `context`
/// before starting.
///
/// # Errors
///
/// Returns an error if the browser event loop cannot be created. Later failures
/// are delivered once through `on_error`.
pub fn run_web(
    options: WebOptions,
    context: Context,
    app: impl WinitApp + 'static,
    on_error: impl FnMut(WinitError) + 'static,
) -> Result<(), WinitError> {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    let proxy = event_loop.create_proxy();
    let repaint_proxy = proxy.clone();
    context.set_request_repaint_callback(move |request| {
        if let Some(request) = RepaintRequest::new(request, Instant::now()) {
            let _ = repaint_proxy.send_event(UserEvent::Repaint(request));
        }
    });
    let active_renderer = options.renderer;
    event_loop.spawn_app(Runner {
        proxy,
        context,
        options,
        active_renderer,
        app,
        on_error,
        window: None,
        webgl_context_guard: None,
        last_webgl_loss: 0,
        generation: 0,
        repaint: RepaintScheduler::default(),
        has_presented: false,
        initial_present_failures: 0,
    });
    Ok(())
}

enum UserEvent {
    Repaint(RepaintRequest),
    GpuReady(u64),
    DeviceLost { generation: u64, reason: String },
    WebGlContextChanged(WindowId),
}

struct CanvasWindow {
    integration: WinitIntegration,
    window: Arc<Window>,
    textures: Textures,
}

struct RendererInitialization {
    result: Rc<RefCell<Option<InitOutcome>>>,
    abort: AbortHandle,
}

impl Drop for RendererInitialization {
    fn drop(&mut self) {
        self.abort.abort();
    }
}

struct InitializingWindow {
    canvas: CanvasWindow,
    initialization: RendererInitialization,
}

enum WebWindow {
    Initializing(InitializingWindow),
    Ready(HostWindow),
    ContextLost(CanvasWindow),
}

impl CanvasWindow {
    fn into_ready(mut self, mut renderer: WgpuRenderer) -> HostWindow {
        renderer.textures = self.textures;
        self.integration
            .set_max_texture_side(renderer.max_texture_side());
        HostWindow {
            renderer,
            integration: self.integration,
            window: self.window,
        }
    }
}

impl WebWindow {
    fn id(&self) -> WindowId {
        match self {
            Self::Initializing(state) => state.canvas.window.id(),
            Self::Ready(state) => state.window.id(),
            Self::ContextLost(state) => state.window.id(),
        }
    }

    fn input_parts(&mut self) -> (&Arc<Window>, &mut WinitIntegration) {
        match self {
            Self::Initializing(state) => (&state.canvas.window, &mut state.canvas.integration),
            Self::Ready(state) => (&state.window, &mut state.integration),
            Self::ContextLost(state) => (&state.window, &mut state.integration),
        }
    }

    fn into_canvas(self) -> CanvasWindow {
        match self {
            Self::Initializing(state) => state.canvas,
            Self::Ready(state) => CanvasWindow {
                window: state.window,
                integration: state.integration,
                textures: state.renderer.textures,
            },
            Self::ContextLost(state) => state,
        }
    }
}

struct Runner<A, E> {
    proxy: EventLoopProxy<UserEvent>,
    context: Context,
    options: WebOptions,
    active_renderer: WebRenderer,
    app: A,
    on_error: E,
    window: Option<WebWindow>,
    webgl_context_guard: Option<WebGlContextGuard>,
    last_webgl_loss: u64,
    generation: u64,
    repaint: RepaintScheduler,
    has_presented: bool,
    initial_present_failures: u8,
}

impl<A: WinitApp, E: FnMut(WinitError)> Runner<A, E> {
    fn open(&mut self, event_loop: &ActiveEventLoop, textures: Textures) -> Result<(), WinitError> {
        let window = Arc::new(
            event_loop.create_window(
                WindowAttributes::default()
                    .with_title("Dockspace")
                    .with_canvas(Some(self.options.canvas.clone())),
            )?,
        );
        let guard =
            WebGlContextGuard::attach(self.options.canvas.clone(), window.id(), self.proxy.clone());
        let webgl = Rc::clone(&guard.context);
        self.webgl_context_guard = Some(guard);
        self.last_webgl_loss = 0;
        let integration = WinitIntegration::new(self.context.clone(), &window, event_loop);
        self.initialize(
            event_loop,
            CanvasWindow {
                integration,
                window,
                textures,
            },
            webgl,
        );
        Ok(())
    }

    fn initialize(
        &mut self,
        event_loop: &ActiveEventLoop,
        canvas: CanvasWindow,
        webgl: Rc<WebGlContext>,
    ) {
        self.generation += 1;
        let generation = self.generation;
        let result = Rc::new(RefCell::new(None));
        // Retire pending initialization when its canvas is replaced or loses its context.
        let completion = Rc::downgrade(&result);
        let (abort, registration) = AbortHandle::new_pair();
        let window = Arc::clone(&canvas.window);
        self.window = Some(WebWindow::Initializing(InitializingWindow {
            canvas,
            initialization: RendererInitialization { result, abort },
        }));
        let display = event_loop.owned_display_handle();
        let clear_color = self.options.clear_color;
        let renderer = self.active_renderer;
        let proxy = self.proxy.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let initialization = initialize_renderer(
                display,
                window,
                clear_color,
                renderer,
                &webgl,
                generation,
                proxy.clone(),
            );
            if let Ok(outcome) = Abortable::new(initialization, registration).await
                && let Some(completion) = completion.upgrade()
            {
                completion.replace(Some(outcome));
                let _ = proxy.send_event(UserEvent::GpuReady(generation));
            }
        });
    }

    fn fallback_to_webgl(&mut self, event_loop: &ActiveEventLoop, original_error: WinitError) {
        // Release the old renderer and listener before replacing the canvas.
        // The reused context may emit only patches for textures it already sent.
        self.webgl_context_guard = None;
        let textures = self
            .window
            .take()
            .map_or_else(Textures::default, |state| state.into_canvas().textures);
        let Some(fresh_canvas) = replace_canvas_in_dom(&self.options.canvas) else {
            self.fail(event_loop, original_error);
            return;
        };
        self.options.canvas = fresh_canvas;
        self.active_renderer = WebRenderer::WebGl;
        self.initial_present_failures = 0;
        if let Err(error) = self.open(event_loop, textures) {
            self.fail(event_loop, error);
        }
    }

    fn finish_initialization(&mut self, event_loop: &ActiveEventLoop, generation: u64) {
        if generation != self.generation || self.sync_webgl_context(event_loop) {
            return;
        }
        let Some(WebWindow::Initializing(state)) = &self.window else {
            return;
        };
        let outcome = state.initialization.result.borrow_mut().take();
        match outcome {
            Some(InitOutcome::Ready(renderer)) => {
                if renderer.backend() == wgpu::Backend::Gl {
                    self.active_renderer = WebRenderer::WebGl;
                }
                if let Some(reason) = renderer.device_lost_reason() {
                    drop(renderer);
                    self.handle_device_lost(event_loop, self.generation, reason);
                    return;
                }
                let Some(WebWindow::Initializing(state)) = self.window.take() else {
                    return;
                };
                let mut ready = state.canvas.into_ready(renderer);
                let result =
                    notify_renderer_ready(&mut self.app, &mut ready.renderer, ready.window.id());
                self.window = Some(WebWindow::Ready(ready));
                if let Err(error) = result {
                    if !self.sync_webgl_context(event_loop) {
                        self.fail(event_loop, error);
                    }
                    return;
                }
                self.initial_present_failures = 0;
                self.repaint.resume();
                self.repaint.request(Instant::now());
            }
            Some(InitOutcome::RetryWebGlOnFreshCanvas(error)) => {
                self.fallback_to_webgl(event_loop, error);
            }
            Some(InitOutcome::Failed(error)) => self.fail(event_loop, error),
            Some(InitOutcome::AwaitWebGlRestore) | None => {}
        }
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: WinitError) {
        self.webgl_context_guard = None;
        self.window = None;
        (self.on_error)(error);
        event_loop.exit();
    }

    fn handle_device_lost(
        &mut self,
        event_loop: &ActiveEventLoop,
        generation: u64,
        reason: String,
    ) {
        if generation != self.generation
            || self.sync_webgl_context(event_loop)
            || self.window.is_none()
        {
            return;
        }
        let backend = match self.active_renderer {
            WebRenderer::Auto => "WebGPU",
            WebRenderer::WebGl => "WebGL2",
        };
        let error = WinitError::DeviceLost { backend, reason };
        if !self.has_presented && self.active_renderer == WebRenderer::Auto {
            web_sys::console::warn_1(
                &format!("{error}. Replacing canvas to fall back to WebGL2.").into(),
            );
            self.fallback_to_webgl(event_loop, error);
        } else {
            self.fail(event_loop, error);
        }
    }

    // A loss invalidates the renderer even if the browser already restored the
    // context before winit drained its queued notifications.
    fn sync_webgl_context(&mut self, event_loop: &ActiveEventLoop) -> bool {
        let Some(guard) = &self.webgl_context_guard else {
            return false;
        };
        let status = guard.context.observe();
        if status.loss_epoch != self.last_webgl_loss {
            self.last_webgl_loss = status.loss_epoch;
            if let Some(state) = self.window.take() {
                self.window = Some(WebWindow::ContextLost(state.into_canvas()));
                self.active_renderer = WebRenderer::WebGl;
                self.has_presented = false;
            }
        }
        if status.lost {
            return true;
        }
        let Some(WebWindow::ContextLost(canvas)) = self
            .window
            .take_if(|state| matches!(state, WebWindow::ContextLost(_)))
        else {
            return false;
        };
        let webgl = Rc::clone(&guard.context);
        self.initialize(event_loop, canvas, webgl);
        true
    }

    fn handle_initial_present_failure(&mut self, event_loop: &ActiveEventLoop, reason: DropReason) {
        if self.sync_webgl_context(event_loop) {
            return;
        }
        let backend = match self.active_renderer {
            WebRenderer::Auto => "WebGPU",
            WebRenderer::WebGl => "WebGL2",
        };
        let error = WinitError::InitialPresentationFailed {
            backend,
            reason: reason.description(),
        };
        if self.active_renderer == WebRenderer::Auto {
            web_sys::console::warn_1(
                &format!("{error}. Replacing canvas to fall back to WebGL2.").into(),
            );
            self.fallback_to_webgl(event_loop, error);
        } else {
            self.fail(event_loop, error);
        }
    }

    fn redraw(&mut self, event_loop: &ActiveEventLoop) {
        if self.sync_webgl_context(event_loop) {
            return;
        }
        let Some(WebWindow::Ready(state)) = &mut self.window else {
            return;
        };
        let render_result =
            state.render(event_loop, &self.context, &mut self.app, &mut self.repaint);
        let drop_reason = state.renderer.drop_reason(state.window.id());
        let device_lost_reason = state.renderer.device_lost_reason();
        match render_result {
            Ok(control) => {
                if let Some(reason) = device_lost_reason {
                    self.handle_device_lost(event_loop, self.generation, reason);
                    return;
                }
                if drop_reason.is_none() {
                    self.has_presented = true;
                    self.initial_present_failures = 0;
                } else if !self.has_presented
                    && let Some(reason) = drop_reason
                {
                    match reason {
                        DropReason::ZeroSized | DropReason::Occluded => {
                            // Keep a paced startup check alive so a canvas that starts
                            // 0x0 or hidden still presents once layout settles.
                            self.repaint.request(Instant::now());
                        }
                        DropReason::Validation | DropReason::DeviceLost => {
                            self.handle_initial_present_failure(event_loop, reason);
                            return;
                        }
                        DropReason::Lost
                        | DropReason::RecreationFailed
                        | DropReason::Outdated
                        | DropReason::TimedOut => {
                            self.initial_present_failures =
                                self.initial_present_failures.saturating_add(1);
                            if self.initial_present_failures >= MAX_INITIAL_PRESENT_FAILURES {
                                self.handle_initial_present_failure(event_loop, reason);
                                return;
                            }
                        }
                    }
                }
                match control {
                    FrameControl::Continue => {}
                    FrameControl::Repaint => self.repaint.request(Instant::now()),
                    FrameControl::Exit => event_loop.exit(),
                }
            }
            Err(error) => {
                if !self.sync_webgl_context(event_loop) {
                    self.fail(event_loop, error);
                }
            }
        }
    }

    fn schedule(&mut self, event_loop: &ActiveEventLoop) {
        // Pending input and repaint requests cannot spin while GPU init awaits JS.
        let window = match &self.window {
            Some(WebWindow::Ready(state)) => Some(state.window.as_ref()),
            _ => None,
        };
        schedule_repaint(event_loop, window, &mut self.repaint, |_| false);
    }
}

impl<A: WinitApp, E: FnMut(WinitError)> ApplicationHandler<UserEvent> for Runner<A, E> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            self.repaint.resume();
            self.repaint.request(Instant::now());
        } else if let Err(error) = self.open(event_loop, Textures::default()) {
            self.fail(event_loop, error);
        }
        self.schedule(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        let Some(state) = &mut self.window else {
            return;
        };
        let (window, integration) = state.input_parts();
        match process_window_event(window, integration, id, &event, &mut self.repaint) {
            WindowUpdate::Ignored => return,
            WindowUpdate::Destroyed => event_loop.exit(),
            WindowUpdate::Redraw => self.redraw(event_loop),
            WindowUpdate::Input => {
                if let (WebWindow::Ready(state), WindowEvent::Resized(size)) = (state, event) {
                    state.renderer.resize(id, size);
                }
            }
        }
        self.schedule(event_loop);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::GpuReady(generation) => self.finish_initialization(event_loop, generation),
            UserEvent::DeviceLost { generation, reason } => {
                self.handle_device_lost(event_loop, generation, reason);
            }
            UserEvent::WebGlContextChanged(id) => {
                if self.window.as_ref().is_some_and(|state| state.id() == id) {
                    self.sync_webgl_context(event_loop);
                }
            }
            UserEvent::Repaint(request) => {
                request_current_root_repaint(request, &self.context, &mut self.repaint);
            }
        }
        self.schedule(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.schedule(event_loop);
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.webgl_context_guard = None;
        self.window = None;
    }
}
