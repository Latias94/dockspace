//! WGPU presentation for multiple winit windows sharing one egui context.

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use crate::SurfacePresentationResult;
use dockspace_winit::RepaintScheduler;
use egui_wgpu::wgpu;
use web_time::Instant;
use winit::dpi::PhysicalSize;
use winit::event_loop::OwnedDisplayHandle;
use winit::window::{Window, WindowId};

use self::surface::{AcquiredFrame, SurfaceState};
use self::textures::FormatRenderer;
pub(super) use self::textures::Textures;
use super::WinitError;
#[cfg(all(test, target_os = "linux", feature = "x11"))]
use super::WinitIntegration;

mod attachments;
mod surface;
mod textures;

/// Repaint scheduling after a renderer attempt for one window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RepaintPacing {
    /// Minimum delay for pending repaint requests, even without an automatic retry.
    pub backoff: Option<Duration>,
    /// Whether the renderer requests another frame at the applicable backoff.
    pub auto_retry: bool,
}

impl RepaintPacing {
    /// Applies renderer pacing and any automatic retry to the window's scheduler.
    /// Outstanding repaint requests are preserved.
    pub fn apply(self, repaint: &mut RepaintScheduler, now: Instant) {
        if let Some(deadline) = self.backoff.and_then(|delay| now.checked_add(delay)) {
            repaint.defer_until(deadline);
        } else {
            repaint.resume();
        }
        if self.auto_retry {
            repaint.request(now);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DropReason {
    ZeroSized,
    RecreationFailed,
    Outdated,
    Lost,
    TimedOut,
    Occluded,
    Validation,
    DeviceLost,
}

impl DropReason {
    pub(super) const fn description(self) -> &'static str {
        match self {
            Self::ZeroSized => "zero-sized window",
            Self::RecreationFailed => "surface recreation failed",
            Self::Outdated => "surface outdated",
            Self::Lost => "surface lost",
            Self::TimedOut => "surface timeout",
            Self::Occluded => "surface occluded",
            Self::Validation => "surface validation failure",
            Self::DeviceLost => "graphics device lost",
        }
    }

    const fn repaint_pacing(self) -> RepaintPacing {
        let (millis, auto_retry) = match self {
            Self::Outdated | Self::Lost | Self::TimedOut => (16, true),
            Self::RecreationFailed => (250, true),
            Self::ZeroSized | Self::Occluded | Self::Validation | Self::DeviceLost => (250, false),
        };
        RepaintPacing {
            backoff: Some(Duration::from_millis(millis)),
            auto_retry,
        }
    }
}

#[derive(Default)]
struct DeviceHealth {
    lost: AtomicBool,
    lost_reason: Mutex<Option<String>>,
    uncaptured_errors: AtomicUsize,
}

impl DeviceHealth {
    fn record_device_lost(&self, reason: wgpu::DeviceLostReason, message: String) {
        // Intentional shutdown drops or destroys the device cleanly; do not treat it as a fault.
        if reason == wgpu::DeviceLostReason::Destroyed {
            return;
        }
        let summary = if message.trim().is_empty() {
            "unknown driver or browser graphics reset".to_owned()
        } else {
            message
        };
        if let Ok(mut guard) = self.lost_reason.lock()
            && guard.is_none()
        {
            *guard = Some(summary);
        }
        self.lost.store(true, Ordering::Release);
    }

    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    fn lost_reason(&self) -> Option<String> {
        self.lost_reason.lock().ok().and_then(|guard| guard.clone())
    }

    fn frame_health(&self, errors_before: usize) -> Result<(), DropReason> {
        if self.is_lost() {
            Err(DropReason::DeviceLost)
        } else if self.uncaptured_errors.load(Ordering::Acquire) != errors_before {
            Err(DropReason::Validation)
        } else {
            Ok(())
        }
    }
}

/// Ensures any staged `Queue::write_buffer` / `Queue::write_texture` writes are
/// flushed even if an early return skips explicit submission (see egui#7928).
struct RendererQueueGuard<'queue> {
    queue: &'queue wgpu::Queue,
    submitted: bool,
}

impl Drop for RendererQueueGuard<'_> {
    fn drop(&mut self) {
        if !self.submitted {
            self.queue.submit([]);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(super) enum RendererInitError {
    #[error("WebGPU returned a software fallback adapter")]
    SoftwareFallbackWebGpu,
    #[error(transparent)]
    Wgpu(#[from] egui_wgpu::WgpuError),
}

impl From<RendererInitError> for WinitError {
    fn from(error: RendererInitError) -> Self {
        match error {
            RendererInitError::Wgpu(error) => error.into(),
            RendererInitError::SoftwareFallbackWebGpu => Self::Renderer(
                egui_wgpu::WgpuError::CustomNativeAdapterSelectionError(error.to_string()),
            ),
        }
    }
}

type DeviceLostCallback = Arc<dyn Fn(String) + Send + Sync>;

#[derive(Clone)]
pub(super) struct RendererSettings {
    pub(super) required_features: wgpu::Features,
    pub(super) required_limits: Option<wgpu::Limits>,
    pub(super) present_mode: wgpu::PresentMode,
    pub(super) renderer_options: egui_wgpu::RendererOptions,
}

impl Default for RendererSettings {
    fn default() -> Self {
        Self {
            required_features: wgpu::Features::empty(),
            required_limits: None,
            present_mode: wgpu::PresentMode::AutoVsync,
            renderer_options: egui_wgpu::RendererOptions::default(),
        }
    }
}

/// Configuration for a [`WgpuRenderer`] and its first window.
#[derive(Clone)]
pub struct WgpuRendererOptions {
    /// Background under the first window's egui output.
    pub clear_color: egui::Color32,
    /// WGPU backends eligible for the shared adapter.
    pub backends: wgpu::Backends,
    display: OwnedDisplayHandle,
    on_device_lost: Option<DeviceLostCallback>,
    pub(super) settings: RendererSettings,
}

impl WgpuRendererOptions {
    /// Uses the owned display handle from the window's winit event loop.
    ///
    /// The instance retains the handle for the lifetime of all attached surfaces.
    /// The default backend set honors `WGPU_BACKEND` where supported. Otherwise
    /// it enables the primary and GL backends on desktop and WebGPU and WebGL2
    /// in a browser.
    #[must_use]
    pub fn new(display: OwnedDisplayHandle) -> Self {
        Self {
            display,
            clear_color: egui::Color32::from_rgb(24, 26, 30),
            backends: wgpu::Backends::from_env().unwrap_or(if cfg!(target_arch = "wasm32") {
                wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL
            } else {
                wgpu::Backends::PRIMARY | wgpu::Backends::GL
            }),
            on_device_lost: None,
            settings: RendererSettings::default(),
        }
    }

    /// Requests these features from the shared device.
    /// Initialization fails if the selected adapter cannot provide them.
    #[must_use]
    pub fn with_required_features(mut self, features: wgpu::Features) -> Self {
        self.settings.required_features = features;
        self
    }

    /// Requests these limits from the shared device instead of choosing defaults.
    /// Initialization fails if the selected adapter cannot provide them.
    #[must_use]
    pub fn with_required_limits(mut self, limits: wgpu::Limits) -> Self {
        self.settings.required_limits = Some(limits);
        self
    }

    /// Chooses the presentation mode for each attached surface.
    /// Automatic modes let WGPU pick a supported fallback.
    #[must_use]
    pub fn with_present_mode(mut self, mode: wgpu::PresentMode) -> Self {
        self.settings.present_mode = mode;
        self
    }

    /// Configures egui rendering, including the sample count and depth/stencil format.
    /// Paint callback pipelines must use the same attachment formats and sample count.
    #[must_use]
    pub fn with_renderer_options(mut self, options: egui_wgpu::RendererOptions) -> Self {
        self.settings.renderer_options = options;
        self
    }

    /// Installs a notification callback for unrecoverable GPU failures.
    ///
    /// Use it to wake the event loop, then call
    /// [`WgpuRenderer::check_device_health`] to retrieve the failure.
    #[must_use]
    pub fn with_device_lost_callback(
        mut self,
        callback: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        self.on_device_lost = Some(Arc::new(callback));
        self
    }
}

/// Presents egui output to winit windows on a shared GPU device.
///
/// All attached windows share the texture namespace of one [`egui::Context`].
/// For each output, stage its texture changes and attempt to paint its window
/// before producing the next output. Retry a dropped attempt with fresh output.
pub struct WgpuRenderer {
    // Rust drops fields in declaration order. Release every surface and its
    // retained window before the renderers, device, and instance.
    surfaces: HashMap<WindowId, SurfaceState>,
    egui_renderers: HashMap<wgpu::TextureFormat, FormatRenderer>,
    queue: wgpu::Queue,
    device: wgpu::Device,
    adapter: wgpu::Adapter,
    instance: wgpu::Instance,
    backend: wgpu::Backend,
    health: Arc<DeviceHealth>,
    present_mode: wgpu::PresentMode,
    renderer_options: egui_wgpu::RendererOptions,
    pub(super) textures: Textures,
}

fn is_software_fallback_webgpu_adapter(adapter_info: &wgpu::AdapterInfo) -> bool {
    adapter_info.backend == wgpu::Backend::BrowserWebGpu
        && adapter_info.device_type == wgpu::DeviceType::Cpu
}

fn required_limits_candidates(
    backend: wgpu::Backend,
    adapter_limits: &wgpu::Limits,
) -> Vec<wgpu::Limits> {
    let downlevel = wgpu::Limits::downlevel_webgl2_defaults()
        .using_resolution(adapter_limits.clone())
        .using_alignment(adapter_limits.clone());
    if backend == wgpu::Backend::Gl {
        return vec![downlevel];
    }
    let primary = wgpu::Limits::default()
        .using_resolution(adapter_limits.clone())
        .using_alignment(adapter_limits.clone());
    vec![primary, downlevel]
}

fn unsupported_configuration(message: std::fmt::Arguments<'_>) -> egui_wgpu::WgpuError {
    egui_wgpu::WgpuError::CustomNativeAdapterSelectionError(message.to_string())
}

#[allow(clippy::cast_precision_loss)]
fn effective_screen_descriptor(
    physical_size: winit::dpi::PhysicalSize<u32>,
    max_texture_dimension_2d: u32,
    pixels_per_point: f32,
) -> Option<egui_wgpu::ScreenDescriptor> {
    let winit::dpi::PhysicalSize { width, height } = physical_size;
    if width == 0 || height == 0 {
        return None;
    }
    let longest = width.max(height);
    let capped = longest.min(max_texture_dimension_2d.max(1));
    // Use the same ratio for both axes and PPP. Integer division rounds the
    // framebuffer extents down without shifting the scale used by egui input.
    let scale_extent = |extent| {
        u32::try_from((u64::from(extent) * u64::from(capped) / u64::from(longest)).max(1)).ok()
    };
    let scale = capped as f32 / longest as f32;
    Some(egui_wgpu::ScreenDescriptor {
        size_in_pixels: [scale_extent(width)?, scale_extent(height)?],
        pixels_per_point: pixels_per_point * scale,
    })
}

fn select_opaque_alpha_mode(supported: &[wgpu::CompositeAlphaMode]) -> wgpu::CompositeAlphaMode {
    if supported.contains(&wgpu::CompositeAlphaMode::Opaque) {
        wgpu::CompositeAlphaMode::Opaque
    } else {
        wgpu::CompositeAlphaMode::Auto
    }
}

const fn preferred_frame_latency(is_ios: bool) -> u32 {
    // Low-latency (1) minimizes pointer/drag-to-photon lag for interactive GUIs;
    // iOS requires 2 to avoid halving display refresh rate.
    if is_ios { 2 } else { 1 }
}

const fn backend_display_name(backend: wgpu::Backend) -> &'static str {
    match backend {
        wgpu::Backend::BrowserWebGpu => "WebGPU",
        wgpu::Backend::Gl => {
            if cfg!(target_arch = "wasm32") {
                "WebGL2"
            } else {
                "OpenGL"
            }
        }
        wgpu::Backend::Vulkan => "Vulkan",
        wgpu::Backend::Metal => "Metal",
        wgpu::Backend::Dx12 => "DirectX 12",
        wgpu::Backend::Noop => "Noop",
    }
}

fn log_gpu_diagnostic(is_error: bool, message: &str) {
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    {
        if is_error {
            web_sys::console::error_1(&message.into());
        } else {
            web_sys::console::info_1(&message.into());
        }
    }
    #[cfg(not(all(feature = "web", target_arch = "wasm32")))]
    {
        if is_error {
            eprintln!("{message}");
        }
    }
}

fn monitor_device_health(
    device: &wgpu::Device,
    on_device_lost: Option<DeviceLostCallback>,
) -> Arc<DeviceHealth> {
    let health = Arc::new(DeviceHealth::default());
    {
        let health = Arc::clone(&health);
        let on_device_lost = on_device_lost.clone();
        device.on_uncaptured_error(Arc::new(move |error: wgpu::Error| {
            log_gpu_diagnostic(true, &format!("Dockspace WGPU uncaptured error: {error}"));
            if matches!(error, wgpu::Error::OutOfMemory { .. }) {
                let reason = error.to_string();
                health.record_device_lost(wgpu::DeviceLostReason::Unknown, reason.clone());
                if let Some(callback) = &on_device_lost {
                    callback(reason);
                }
            }
            health.uncaptured_errors.fetch_add(1, Ordering::Release);
        }));
    }
    {
        let health = Arc::clone(&health);
        device.set_device_lost_callback(move |reason, message| {
            if reason == wgpu::DeviceLostReason::Destroyed {
                return;
            }
            log_gpu_diagnostic(
                true,
                &format!("Dockspace WGPU device lost ({reason:?}): {message}"),
            );
            health.record_device_lost(reason, message);
            if let Some(callback) = &on_device_lost {
                callback(
                    health
                        .lost_reason()
                        .unwrap_or_else(|| "unknown graphics device loss".to_owned()),
                );
            }
        });
    }
    health
}

async fn request_best_adapter(
    instance: &wgpu::Instance,
    compatible_surface: Option<&wgpu::Surface<'_>>,
    allow_fallback_adapter: bool,
) -> Result<wgpu::Adapter, egui_wgpu::WgpuError> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Ok(adapter) = wgpu::util::initialize_adapter_from_env(instance, compatible_surface).await
    {
        return Ok(adapter);
    }
    let power_preference =
        wgpu::PowerPreference::from_env().unwrap_or(wgpu::PowerPreference::HighPerformance);
    match instance
        .request_adapter(&wgpu::RequestAdapterOptions {
            power_preference,
            compatible_surface,
            force_fallback_adapter: false,
            apply_limit_buckets: false,
        })
        .await
    {
        Ok(adapter) => Ok(adapter),
        Err(primary_error) if allow_fallback_adapter => instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference,
                compatible_surface,
                force_fallback_adapter: true,
                apply_limit_buckets: false,
            })
            .await
            .map_err(|_| primary_error.into()),
        Err(primary_error) => Err(primary_error.into()),
    }
}

impl WgpuRenderer {
    /// Creates the shared device and attaches the first window.
    ///
    /// On the web, when both WebGPU and WebGL2 are enabled, initialization
    /// can fall back to WebGL2 until WebGPU claims the canvas. A fallback after
    /// that point needs a fresh canvas, as managed by `run_web`.
    ///
    /// # Errors
    ///
    /// Returns an error if no compatible adapter, device, or surface can be
    /// initialized for the first window.
    pub async fn new(
        window: Arc<Window>,
        options: WgpuRendererOptions,
    ) -> Result<Self, WinitError> {
        #[cfg(target_arch = "wasm32")]
        let options = if options
            .backends
            .contains(wgpu::Backends::BROWSER_WEBGPU | wgpu::Backends::GL)
        {
            let webgpu = WgpuRendererOptions {
                backends: wgpu::Backends::BROWSER_WEBGPU,
                ..options.clone()
            };
            let mut canvas_claimed = false;
            match Self::new_with_canvas_hook(Arc::clone(&window), webgpu, true, || {
                canvas_claimed = true;
            })
            .await
            {
                Ok(renderer) => {
                    renderer.check_device_health()?;
                    return Ok(renderer);
                }
                Err(error) if canvas_claimed => return Err(error.into()),
                Err(_) => WgpuRendererOptions {
                    backends: wgpu::Backends::GL,
                    ..options
                },
            }
        } else {
            options
        };
        let renderer = Self::new_with_canvas_hook(window, options, false, || {}).await?;
        renderer.check_device_health()?;
        Ok(renderer)
    }

    pub(super) async fn new_with_canvas_hook(
        window: Arc<Window>,
        options: WgpuRendererOptions,
        reject_software_webgpu: bool,
        mut on_canvas_claim: impl FnMut(),
    ) -> Result<Self, RendererInitError> {
        let WgpuRendererOptions {
            clear_color,
            backends,
            display,
            on_device_lost,
            settings,
        } = options;
        let descriptor = wgpu::InstanceDescriptor {
            backends,
            flags: wgpu::InstanceFlags::from_build_config().with_env(),
            backend_options: wgpu::BackendOptions::from_env_or_default(),
            memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
            display: Some(Box::new(display)),
        };
        let instance = wgpu::Instance::new(descriptor);
        #[cfg(not(target_arch = "wasm32"))]
        let surface = Some(
            instance
                .create_surface(Arc::clone(&window))
                .map_err(egui_wgpu::WgpuError::from)?,
        );
        // A browser canvas cannot change context type. WebGPU requests must
        // succeed before claiming it; WebGL needs its canvas to select an adapter.
        #[cfg(target_arch = "wasm32")]
        let surface = if backends.contains(wgpu::Backends::GL) {
            on_canvas_claim();
            Some(
                instance
                    .create_surface(Arc::clone(&window))
                    .map_err(egui_wgpu::WgpuError::from)?,
            )
        } else {
            None
        };
        let adapter =
            request_best_adapter(&instance, surface.as_ref(), !reject_software_webgpu).await?;
        let adapter_info = adapter.get_info();
        if reject_software_webgpu && is_software_fallback_webgpu_adapter(&adapter_info) {
            return Err(RendererInitError::SoftwareFallbackWebGpu);
        }
        let unsupported_features = settings.required_features - adapter.features();
        if !unsupported_features.is_empty() {
            return Err(unsupported_configuration(format_args!(
                "missing required GPU features: {unsupported_features:?}"
            ))
            .into());
        }
        let adapter_limits = adapter.limits();
        if let Some(limits) = &settings.required_limits
            && !limits.check_limits(&adapter_limits)
        {
            return Err(unsupported_configuration(format_args!(
                "requested device limits exceed the selected adapter's capabilities"
            ))
            .into());
        }
        let memory_hints = if cfg!(target_arch = "wasm32") {
            wgpu::MemoryHints::MemoryUsage
        } else {
            wgpu::MemoryHints::Performance
        };
        let mut candidates = settings
            .required_limits
            .map_or_else(
                || required_limits_candidates(adapter_info.backend, &adapter_limits),
                |limits| vec![limits],
            )
            .into_iter()
            .peekable();
        let (device, queue) = loop {
            let required_limits = candidates
                .next()
                .expect("at least one required_limits candidate");
            match adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("dockspace device"),
                    required_features: settings.required_features,
                    required_limits,
                    memory_hints: memory_hints.clone(),
                    ..Default::default()
                })
                .await
            {
                Ok(pair) => break pair,
                Err(_) if candidates.peek().is_some() => continue,
                Err(error) => return Err(egui_wgpu::WgpuError::from(error).into()),
            }
        };
        let health = monitor_device_health(&device, on_device_lost);
        let surface = match surface {
            Some(surface) => surface,
            None => {
                on_canvas_claim();
                instance
                    .create_surface(Arc::clone(&window))
                    .map_err(egui_wgpu::WgpuError::from)?
            }
        };
        let surface = SurfaceState::new(
            surface,
            &adapter,
            &device,
            clear_color,
            settings.present_mode,
            settings.renderer_options,
        )?;
        log_gpu_diagnostic(
            false,
            &format!(
                "Dockspace WGPU adapter: {} ({}, {:?})",
                adapter_info.name,
                backend_display_name(adapter_info.backend),
                adapter_info.device_type
            ),
        );
        Ok(Self {
            surfaces: HashMap::from([(window.id(), surface)]),
            egui_renderers: HashMap::new(),
            queue,
            device,
            adapter,
            instance,
            backend: adapter_info.backend,
            health,
            present_mode: settings.present_mode,
            renderer_options: settings.renderer_options,
            textures: Textures::default(),
        })
    }

    /// Attaches another window from the renderer's winit event loop.
    ///
    /// An already attached window keeps its current surface and clear color.
    /// The surface owns a window reference until [`Self::detach_window`] or
    /// renderer drop.
    ///
    /// # Errors
    ///
    /// Returns an error if the shared device was lost, the surface cannot be
    /// created, or the shared adapter cannot present to it.
    pub fn attach_window(
        &mut self,
        window: Arc<Window>,
        clear_color: egui::Color32,
    ) -> Result<(), WinitError> {
        self.check_device_health()?;
        let id = window.id();
        if let std::collections::hash_map::Entry::Vacant(entry) = self.surfaces.entry(id) {
            let surface = self
                .instance
                .create_surface(window)
                .map_err(egui_wgpu::WgpuError::from)?;
            entry.insert(SurfaceState::new(
                surface,
                &self.adapter,
                &self.device,
                clear_color,
                self.present_mode,
                self.renderer_options,
            )?);
        }
        Ok(())
    }

    /// Releases the window's surface and any renderer format it alone used.
    ///
    /// The surface retains an `Arc<Window>`. On close, detach the surface and
    /// release the application's remaining window owners so winit can destroy it.
    ///
    /// The shared device and live egui textures stay available for other
    /// windows and later attachments. An unknown ID has no effect.
    pub fn detach_window(&mut self, id: WindowId) {
        if let Some(surface) = self.surfaces.remove(&id) {
            let format = surface.config.format;
            drop(surface);
            self.release_unused_format(format);
        }
    }

    /// Records a window's physical size for the next paint attempt.
    ///
    /// Zero-sized windows drop frames until resized again. An unknown ID has no
    /// effect.
    pub fn resize(&mut self, id: WindowId, size: PhysicalSize<u32>) {
        if let Some(surface) = self.surfaces.get_mut(&id) {
            surface.resize(size);
        }
    }

    /// Stages the next output's shared texture changes before painting it.
    ///
    /// Stage every output from the context in order, including outputs with
    /// empty deltas. Dropped acquisitions retain changes for the next window
    /// that can present.
    pub fn stage_textures(&mut self, delta: egui::TexturesDelta) {
        self.textures.stage(delta);
    }

    /// Attempts to present the current output to the attached window.
    ///
    /// A successful attempt submits rendering and hands the frame to WGPU for
    /// presentation. An unattached ID or a mismatched window drops the frame.
    pub fn paint(
        &mut self,
        id: WindowId,
        window: &Arc<Window>,
        pixels_per_point: f32,
        clipped_primitives: &[egui::ClippedPrimitive],
    ) -> SurfacePresentationResult {
        self.paint_with_acquire(
            id,
            window,
            pixels_per_point,
            clipped_primitives,
            |surface| surface.get_current_texture(),
        )
    }

    /// Paints with a host-provided scope around drawable acquisition.
    ///
    /// The renderer creates or recreates the surface and configures it before
    /// invoking `with_acquisition`. A macOS host can temporarily detach a hidden
    /// window's content view in that scope and restore it before rendering and
    /// presentation. Invoke the supplied acquisition callback synchronously.
    /// Skipping it drops the frame as occluded. Additional calls have no effect.
    pub fn paint_with_acquisition(
        &mut self,
        id: WindowId,
        window: &Arc<Window>,
        pixels_per_point: f32,
        clipped_primitives: &[egui::ClippedPrimitive],
        with_acquisition: impl FnOnce(&mut dyn FnMut()),
    ) -> SurfacePresentationResult {
        self.paint_with_acquire(
            id,
            window,
            pixels_per_point,
            clipped_primitives,
            |surface| acquire_in_scope(with_acquisition, || surface.get_current_texture()),
        )
    }

    /// Maximum texture side in pixels for this device.
    #[must_use]
    pub fn max_texture_side(&self) -> usize {
        self.device.limits().max_texture_dimension_2d as usize
    }

    /// Returns the shared instance used to create attached surfaces.
    #[must_use]
    pub const fn instance(&self) -> &wgpu::Instance {
        &self.instance
    }

    /// Returns the adapter selected for the shared device.
    #[must_use]
    pub const fn adapter(&self) -> &wgpu::Adapter {
        &self.adapter
    }

    /// Returns the device used by egui renderers and their paint callbacks.
    #[must_use]
    pub const fn device(&self) -> &wgpu::Device {
        &self.device
    }

    /// Returns the shared rendering queue.
    #[must_use]
    pub const fn queue(&self) -> &wgpu::Queue {
        &self.queue
    }

    /// Returns the color format already selected for an attached window.
    #[must_use]
    pub fn surface_format(&self, id: WindowId) -> Option<wgpu::TextureFormat> {
        self.surfaces.get(&id).map(|state| state.config.format)
    }

    /// Returns the sample count used by the egui render pass.
    #[must_use]
    pub const fn sample_count(&self) -> u32 {
        attachments::sample_count(self.renderer_options)
    }

    /// Returns the depth/stencil attachment format used by the egui render pass.
    #[must_use]
    pub const fn depth_stencil_format(&self) -> Option<wgpu::TextureFormat> {
        self.renderer_options.depth_stencil_format
    }

    /// Accesses the egui renderer for an attached surface's color format.
    ///
    /// The renderer is ready for callback resources and native textures before the
    /// first frame. The format and attachment options must be supported by the device.
    /// Each color format has its own callback resources and native texture IDs.
    /// The host uploads staged egui-managed textures when painting the format.
    pub fn with_egui_renderer_mut<R>(
        &mut self,
        format: wgpu::TextureFormat,
        f: impl FnOnce(&mut egui_wgpu::Renderer) -> R,
    ) -> R {
        f(self.egui_renderer(format).1)
    }

    /// Registers an `Rgba8Unorm` texture view with the egui renderer for `format`.
    ///
    /// Re-register application textures when the device or format is replaced.
    #[must_use]
    pub fn register_native_texture(
        &mut self,
        format: wgpu::TextureFormat,
        view: &wgpu::TextureView,
        filter: wgpu::FilterMode,
    ) -> egui::TextureId {
        let (device, renderer) = self.egui_renderer(format);
        renderer.register_native_texture(device, view, filter)
    }

    /// Replaces an existing native texture's view on the egui renderer for `format`.
    ///
    /// `id` identifies a texture registered on the same device and format.
    pub fn update_egui_texture_from_wgpu_texture(
        &mut self,
        format: wgpu::TextureFormat,
        view: &wgpu::TextureView,
        filter: wgpu::FilterMode,
        id: egui::TextureId,
    ) {
        let (device, renderer) = self.egui_renderer(format);
        renderer.update_egui_texture_from_wgpu_texture(device, view, filter, id);
    }

    /// Current pacing for the attached window.
    ///
    /// Use [`RepaintPacing::apply`] with the host's repaint scheduler. A drop
    /// can defer pending requests even when recovery requires a window event or
    /// another application repaint request.
    #[must_use]
    pub fn repaint_pacing(&self, id: WindowId) -> RepaintPacing {
        let Some(state) = self.surfaces.get(&id) else {
            return RepaintPacing::default();
        };
        state.drop_reason.map_or(
            RepaintPacing {
                backoff: None,
                auto_retry: state.needs_reconfigure,
            },
            DropReason::repaint_pacing,
        )
    }

    /// Suggested wait before automatically retrying a recoverable drop or painting again
    /// after a suboptimal presentation.
    ///
    /// Use [`Self::repaint_pacing`] to also pace independently requested frames.
    #[must_use]
    pub fn repaint_delay(&self, id: WindowId) -> Option<Duration> {
        let pacing = self.repaint_pacing(id);
        pacing
            .auto_retry
            .then_some(pacing.backoff.unwrap_or_default())
    }

    /// Checks whether the shared GPU device can keep rendering.
    ///
    /// # Errors
    ///
    /// Returns [`WinitError::DeviceLost`] after an unexpected device loss or
    /// an out-of-memory error. All attached windows share this failure.
    pub fn check_device_health(&self) -> Result<(), WinitError> {
        if let Some(reason) = self.device_lost_reason() {
            Err(WinitError::DeviceLost {
                backend: self.backend_name(),
                reason,
            })
        } else {
            Ok(())
        }
    }

    pub(super) fn drop_reason(&self, id: WindowId) -> Option<DropReason> {
        self.surfaces.get(&id).and_then(|state| state.drop_reason)
    }

    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    pub(super) const fn backend(&self) -> wgpu::Backend {
        self.backend
    }

    pub(super) const fn backend_name(&self) -> &'static str {
        backend_display_name(self.backend)
    }

    pub(super) fn device_lost_reason(&self) -> Option<String> {
        self.health.is_lost().then(|| {
            self.health
                .lost_reason()
                .unwrap_or_else(|| "unknown graphics device loss".to_owned())
        })
    }

    pub(super) fn egui_renderer(
        &mut self,
        format: wgpu::TextureFormat,
    ) -> (&wgpu::Device, &mut egui_wgpu::Renderer) {
        let entry = FormatRenderer::get_or_create(
            &mut self.egui_renderers,
            &self.device,
            format,
            self.renderer_options,
        );
        (&self.device, &mut entry.renderer)
    }

    fn release_unused_format(&mut self, format: wgpu::TextureFormat) {
        if !self
            .surfaces
            .values()
            .any(|state| state.config.format == format)
        {
            self.egui_renderers.remove(&format);
        }
    }

    /// Prepares a drawable surface and returns its format if recovery changed it.
    pub(super) fn prepare_surface(
        &mut self,
        window: &Arc<Window>,
    ) -> Result<Option<wgpu::TextureFormat>, DropReason> {
        let state = self
            .surfaces
            .get_mut(&window.id())
            .ok_or(DropReason::RecreationFailed)?;
        if self.health.is_lost() {
            return Err(DropReason::DeviceLost);
        }
        let prior_format = state.config.format;
        state.ensure_surface(&self.instance, &self.adapter, &self.device, window)?;
        let format = state.config.format;
        if format == prior_format {
            return Ok(None);
        }
        self.release_unused_format(prior_format);
        Ok(Some(format))
    }

    fn paint_with_acquire(
        &mut self,
        id: WindowId,
        window: &Arc<Window>,
        pixels_per_point: f32,
        clipped_primitives: &[egui::ClippedPrimitive],
        acquire: impl FnOnce(&wgpu::Surface<'_>) -> wgpu::CurrentSurfaceTexture,
    ) -> SurfacePresentationResult {
        if id != window.id() {
            return SurfacePresentationResult::Dropped;
        }
        let preparation = self.prepare_surface(window);
        self.paint_prepared(
            window,
            pixels_per_point,
            clipped_primitives,
            preparation,
            acquire,
        )
    }

    pub(super) fn paint_prepared(
        &mut self,
        window: &Window,
        pixels_per_point: f32,
        clipped_primitives: &[egui::ClippedPrimitive],
        preparation: Result<Option<wgpu::TextureFormat>, DropReason>,
        acquire: impl FnOnce(&wgpu::Surface<'_>) -> wgpu::CurrentSurfaceTexture,
    ) -> SurfacePresentationResult {
        let id = window.id();
        let Some(state) = self.surfaces.get_mut(&id) else {
            return SurfacePresentationResult::Dropped;
        };
        let errors_before = self.health.uncaptured_errors.load(Ordering::Acquire);
        let frame = preparation
            .and_then(|_| self.health.frame_health(errors_before))
            .and_then(|()| state.acquire(&self.device, window, pixels_per_point, acquire));
        let outcome = frame
            .and_then(|frame| self.present_frame(window, frame, clipped_primitives, errors_before));
        self.surfaces
            .get_mut(&id)
            .expect("the painted surface is still attached")
            .drop_reason = outcome.err();
        if outcome.is_ok() {
            SurfacePresentationResult::Presented
        } else {
            SurfacePresentationResult::Dropped
        }
    }

    fn present_frame(
        &mut self,
        window: &Window,
        frame: AcquiredFrame,
        clipped_primitives: &[egui::ClippedPrimitive],
        errors_before: usize,
    ) -> Result<(), DropReason> {
        self.health.frame_health(errors_before)?;
        let AcquiredFrame {
            texture,
            format,
            clear_color,
            screen_descriptor,
        } = frame;
        let mut queue_guard = RendererQueueGuard {
            queue: &self.queue,
            submitted: false,
        };

        let renderer = self.textures.prepare_renderer(
            &self.device,
            &self.queue,
            &mut self.egui_renderers,
            format,
            self.renderer_options,
        );
        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("dockspace encoder"),
            });
        let user_commands = renderer.update_buffers(
            &self.device,
            &self.queue,
            &mut encoder,
            clipped_primitives,
            &screen_descriptor,
        );
        let view = texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor::default());
        let attachments = self
            .surfaces
            .get_mut(&window.id())
            .expect("the painted surface is still attached")
            .attachments(&self.device);
        {
            let render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("dockspace egui pass"),
                color_attachments: &[Some(attachments.color(&view, clear_color))],
                depth_stencil_attachment: attachments.depth_stencil(),
                ..Default::default()
            });
            renderer.render(
                &mut render_pass.forget_lifetime(),
                clipped_primitives,
                &screen_descriptor,
            );
        }
        self.queue
            .submit(user_commands.into_iter().chain([encoder.finish()]));
        queue_guard.submitted = true;
        // Current-frame draws may still reference these textures until submission.
        self.textures.free_pending(&mut self.egui_renderers);
        self.health.frame_health(errors_before)?;
        window.pre_present_notify();
        self.queue.present(texture);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = self.device.poll(wgpu::PollType::Poll);
        self.health.frame_health(errors_before)
    }
}

fn acquire_in_scope(
    with_acquisition: impl FnOnce(&mut dyn FnMut()),
    mut acquire: impl FnMut() -> wgpu::CurrentSurfaceTexture,
) -> wgpu::CurrentSurfaceTexture {
    let mut result = None;
    with_acquisition(&mut || {
        result.get_or_insert_with(&mut acquire);
    });
    result.unwrap_or(wgpu::CurrentSurfaceTexture::Occluded)
}

#[cfg(all(test, target_os = "linux", feature = "x11"))]
mod multi_window_smoke;
#[cfg(all(test, target_os = "linux", feature = "x11"))]
mod recovery_tests;

#[cfg(test)]
mod tests {
    use super::{
        DeviceHealth, DropReason, RepaintPacing, acquire_in_scope, effective_screen_descriptor,
        is_software_fallback_webgpu_adapter, preferred_frame_latency, required_limits_candidates,
        select_opaque_alpha_mode,
    };
    use dockspace_winit::RepaintScheduler;
    use egui_wgpu::wgpu;
    use std::time::Duration;
    use web_time::Instant;
    use winit::dpi::PhysicalSize;

    #[test]
    fn recoverable_surface_drops_request_a_paced_retry() {
        let now = Instant::now();
        for (reason, millis) in [
            (DropReason::Lost, 16),
            (DropReason::Outdated, 16),
            (DropReason::TimedOut, 16),
            (DropReason::RecreationFailed, 250),
        ] {
            let mut repaint = RepaintScheduler::default();
            reason.repaint_pacing().apply(&mut repaint, now);
            assert_eq!(
                repaint.deadline(),
                Some(now + Duration::from_millis(millis))
            );
        }
    }

    #[test]
    fn non_retryable_surface_drops_only_defer_existing_repaints() {
        let now = Instant::now();
        for reason in [
            DropReason::ZeroSized,
            DropReason::Occluded,
            DropReason::Validation,
            DropReason::DeviceLost,
        ] {
            let mut repaint = RepaintScheduler::default();
            reason.repaint_pacing().apply(&mut repaint, now);
            assert_eq!(repaint.deadline(), None);
            repaint.request(now);
            assert_eq!(repaint.deadline(), Some(now + Duration::from_millis(250)));
            RepaintPacing::default().apply(&mut repaint, now);
            assert_eq!(repaint.deadline(), Some(now));
        }
    }

    #[test]
    fn host_acquisition_scope_can_decline_or_acquire_once() {
        use wgpu::CurrentSurfaceTexture::{Lost, Occluded};

        let mut acquisitions = 0;
        let mut acquire = || {
            acquisitions += 1;
            Lost
        };
        assert!(matches!(acquire_in_scope(|_| {}, &mut acquire), Occluded));
        assert!(matches!(
            acquire_in_scope(
                |acquire| {
                    acquire();
                    acquire();
                },
                &mut acquire,
            ),
            Lost
        ));
        assert_eq!(acquisitions, 1);
    }

    #[test]
    fn effective_screen_descriptor_rejects_zero_sized_frames() {
        for size in [PhysicalSize::new(0, 800), PhysicalSize::new(800, 0)] {
            assert!(effective_screen_descriptor(size, 4096, 1.0).is_none());
        }
    }

    #[test]
    fn effective_screen_descriptor_preserves_unclamped_frames() {
        let normal = effective_screen_descriptor(PhysicalSize::new(1600, 900), 4096, 2.0).unwrap();
        assert_eq!(normal.size_in_pixels, [1600, 900]);
        assert!((normal.pixels_per_point - 2.0).abs() < f32::EPSILON);
    }

    #[test]
    fn oversized_surface_and_input_use_the_same_scale_on_both_axes() {
        const NATIVE_PPP: f32 = 2.0;
        for ((width, height), expected, logical_size, physical_pointer) in [
            (
                (5120, 2880),
                [4096, 2304],
                [2560.0, 1440.0],
                [4864.0, 2736.0],
            ),
            (
                (2880, 5120),
                [2304, 4096],
                [1440.0, 2560.0],
                [2736.0, 4864.0],
            ),
        ] {
            let size = PhysicalSize::new(width, height);
            let screen = effective_screen_descriptor(size, 4096, NATIVE_PPP).unwrap();
            assert_eq!(screen.size_in_pixels, expected);
            for (extent, expected_extent, pointer) in [
                (
                    screen.size_in_pixels[0],
                    logical_size[0],
                    physical_pointer[0],
                ),
                (
                    screen.size_in_pixels[1],
                    logical_size[1],
                    physical_pointer[1],
                ),
            ] {
                let input_points = pointer / NATIVE_PPP;
                let render_points =
                    f32::from(u16::try_from(extent).unwrap()) / screen.pixels_per_point;
                assert!((render_points - expected_extent).abs() < 1e-3);
                assert!((input_points / render_points - 0.95).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn required_limits_candidates_use_alignment_and_offer_downlevel_webgpu_fallback() {
        let mut adapter_limits = wgpu::Limits::downlevel_webgl2_defaults();
        adapter_limits.max_texture_dimension_2d = 4096;
        adapter_limits.min_uniform_buffer_offset_alignment = 512;

        let gl_candidates = required_limits_candidates(wgpu::Backend::Gl, &adapter_limits);
        assert_eq!(gl_candidates.len(), 1);
        assert_eq!(gl_candidates[0].max_texture_dimension_2d, 4096);
        assert_eq!(gl_candidates[0].min_uniform_buffer_offset_alignment, 512);

        let webgpu_candidates =
            required_limits_candidates(wgpu::Backend::BrowserWebGpu, &adapter_limits);
        assert_eq!(webgpu_candidates.len(), 2);
        assert_eq!(
            webgpu_candidates[0].min_uniform_buffer_offset_alignment,
            512
        );
        assert_eq!(webgpu_candidates[1].max_texture_dimension_2d, 4096);
        assert_eq!(webgpu_candidates[1].max_storage_buffers_per_shader_stage, 0);
    }

    #[test]
    fn opaque_alpha_mode_and_frame_latency_follow_wgpu_gui_defaults() {
        assert_eq!(
            select_opaque_alpha_mode(&[
                wgpu::CompositeAlphaMode::PreMultiplied,
                wgpu::CompositeAlphaMode::Opaque,
            ]),
            wgpu::CompositeAlphaMode::Opaque
        );
        assert_eq!(
            select_opaque_alpha_mode(&[wgpu::CompositeAlphaMode::PreMultiplied]),
            wgpu::CompositeAlphaMode::Auto
        );
        assert_eq!(preferred_frame_latency(false), 1);
        assert_eq!(preferred_frame_latency(true), 2);
    }

    #[test]
    fn device_health_ignores_intentional_destroy_and_records_unexpected_loss() {
        let health = DeviceHealth::default();
        health.record_device_lost(wgpu::DeviceLostReason::Destroyed, "shutdown".to_owned());
        assert!(!health.is_lost());
        assert_eq!(health.lost_reason(), None);

        health.record_device_lost(wgpu::DeviceLostReason::Unknown, "TDR reset".to_owned());
        assert!(health.is_lost());
        assert_eq!(health.lost_reason().as_deref(), Some("TDR reset"));
    }

    #[test]
    fn software_fallback_webgpu_detection_only_rejects_cpu_browser_webgpu_adapters() {
        let adapter = |backend, device_type| wgpu::AdapterInfo {
            name: String::new(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        };

        assert!(is_software_fallback_webgpu_adapter(&adapter(
            wgpu::Backend::BrowserWebGpu,
            wgpu::DeviceType::Cpu,
        )));
        assert!(!is_software_fallback_webgpu_adapter(&adapter(
            wgpu::Backend::BrowserWebGpu,
            wgpu::DeviceType::Other,
        )));
        assert!(!is_software_fallback_webgpu_adapter(&adapter(
            wgpu::Backend::BrowserWebGpu,
            wgpu::DeviceType::DiscreteGpu,
        )));
        assert!(!is_software_fallback_webgpu_adapter(&adapter(
            wgpu::Backend::Gl,
            wgpu::DeviceType::Cpu,
        )));
        assert!(!is_software_fallback_webgpu_adapter(&adapter(
            wgpu::Backend::Vulkan,
            wgpu::DeviceType::Cpu,
        )));
    }
}
