//! Application callbacks shared by desktop and browser complete-output hosts.

use std::{error::Error, time::Duration};

use egui::{Context, RawInput};
use egui_wgpu::wgpu;
use winit::window::WindowId;

use super::WgpuRenderer;
use crate::{DockspaceOutput, SurfacePresentationResult};

/// Application failures returned from a complete-output frame callback.
pub type AppResult<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// Startup and execution failure of a complete-output winit host.
#[derive(Debug, thiserror::Error)]
pub enum WinitError {
    /// The event loop could not start or continue.
    #[error("winit event loop failed: {0}")]
    EventLoop(#[from] winit::error::EventLoopError),
    /// The window system could not create the window.
    #[error("window creation failed: {0}")]
    Window(#[from] winit::error::OsError),
    /// WGPU could not initialize its renderer and presentation surface.
    #[error("WGPU renderer initialization failed: {0}")]
    Renderer(#[from] egui_wgpu::WgpuError),
    /// A browser graphics backend did not finish its asynchronous requests.
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    #[error("{backend} renderer initialization timed out after {timeout_seconds} seconds")]
    RendererTimeout {
        /// Human-readable backend name (for example `"WebGPU"` or `"WebGL2"`).
        backend: &'static str,
        /// Timeout duration in seconds before initialization was aborted.
        timeout_seconds: u32,
    },
    /// A browser graphics backend initialized but could not present its first frame.
    #[cfg(all(feature = "web", target_arch = "wasm32"))]
    #[error("{backend} renderer could not present its first frame ({reason})")]
    InitialPresentationFailed {
        /// Human-readable backend name that failed to present.
        backend: &'static str,
        /// Short diagnostic describing why surface acquisition or presentation dropped.
        reason: &'static str,
    },
    /// The underlying WGPU device or WebGL context was lost and cannot continue rendering.
    #[error("{backend} graphics device was lost: {reason}")]
    DeviceLost {
        /// Human-readable backend name whose device or context was lost.
        backend: &'static str,
        /// Driver or browser reason reported for the device or context loss.
        reason: String,
    },
    /// The application's frame callback failed.
    #[error("application callback failed: {0}")]
    Application(#[source] Box<dyn Error + Send + Sync>),
    /// A single-window runner cannot create another viewport.
    #[error("the single-window runner received a separate native viewport")]
    AdditionalViewport,
    /// A screenshot requires renderer readback, which this runner does not provide.
    #[error("the single-window runner does not support screenshot readback")]
    ScreenshotUnsupported,
}

/// Scheduling decision after one renderer attempt and its exact receipt report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FrameControl {
    /// Wait for input or a requested repaint deadline.
    #[default]
    Continue,
    /// Request another application frame immediately.
    Repaint,
    /// Exit the event loop after this frame.
    Exit,
}

/// Read-only observations after the renderer reported this exact output.
///
/// Durations measure CPU work through the return from `queue.present`. They do
/// not measure GPU completion, display scanout, or input delivery.
pub struct FrameReport<'frame> {
    /// Context used by the application run which produced this output.
    pub context: &'frame Context,
    /// Exact renderer disposition already reported to the docking receipt.
    pub presentation: SurfacePresentationResult,
    /// Renderer diagnostic when the output was dropped, if one is available.
    pub drop_reason: Option<&'static str>,
    /// Accessibility tree update from this complete output, when generated.
    pub accesskit_update: Option<&'frame egui::accesskit::TreeUpdate>,
    /// Tessellated paint primitives retained for this renderer attempt.
    pub primitives: &'frame [egui::ClippedPrimitive],
    /// CPU time spent in [`WinitApp::update`].
    pub update_duration: Duration,
    /// CPU time spent tessellating the output's shapes.
    pub tessellation_duration: Duration,
    /// CPU time spent in the renderer's paint and presentation attempt.
    pub paint_duration: Duration,
    /// Total CPU time from the application update through renderer settlement.
    pub frame_duration: Duration,
}

/// GPU resources for the primary surface of a complete-output winit host.
///
/// Build pipelines and register textures here before returning their egui
/// callbacks or texture IDs from [`WinitApp::update`]. The egui renderer's
/// resources belong to this device and surface color format.
pub struct WgpuContext<'a> {
    renderer: &'a mut WgpuRenderer,
    window: WindowId,
    format: wgpu::TextureFormat,
}

impl WgpuContext<'_> {
    /// Identifies the primary winit window or browser canvas window.
    #[must_use]
    pub const fn window_id(&self) -> WindowId {
        self.window
    }

    /// Returns the adapter used to initialize this device.
    #[must_use]
    pub const fn adapter(&self) -> &wgpu::Adapter {
        self.renderer.adapter()
    }

    /// Returns the device used for egui and its paint callbacks.
    #[must_use]
    pub const fn device(&self) -> &wgpu::Device {
        self.renderer.device()
    }

    /// Returns the shared rendering queue.
    #[must_use]
    pub const fn queue(&self) -> &wgpu::Queue {
        self.renderer.queue()
    }

    /// Returns the color attachment format for this surface.
    #[must_use]
    pub const fn surface_format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Returns the sample count to use in paint callback pipelines.
    #[must_use]
    pub const fn sample_count(&self) -> u32 {
        self.renderer.sample_count()
    }

    /// Returns the depth/stencil attachment format for this surface, if configured.
    #[must_use]
    pub const fn depth_stencil_format(&self) -> Option<wgpu::TextureFormat> {
        self.renderer.depth_stencil_format()
    }

    /// Returns the resource map passed to egui's WGPU paint callbacks.
    pub fn callback_resources(&mut self) -> &mut egui_wgpu::CallbackResources {
        &mut self.renderer_mut().callback_resources
    }

    /// Returns the egui renderer initialized for the primary surface's color format.
    pub fn renderer_mut(&mut self) -> &mut egui_wgpu::Renderer {
        self.renderer.egui_renderer(self.format).1
    }

    /// Registers an `Rgba8Unorm` texture view for egui images in this surface.
    #[must_use]
    pub fn register_native_texture(
        &mut self,
        view: &wgpu::TextureView,
        filter: wgpu::FilterMode,
    ) -> egui::TextureId {
        self.renderer
            .register_native_texture(self.format, view, filter)
    }
}

pub(super) fn notify_renderer_ready(
    app: &mut (impl WinitApp + ?Sized),
    renderer: &mut WgpuRenderer,
    window: WindowId,
) -> Result<(), WinitError> {
    let format = renderer
        .surface_format(window)
        .ok_or(egui_wgpu::WgpuError::NoSurfaceFormatsAvailable)?;
    app.renderer_backend_ready(renderer.backend_name());
    install_renderer_resources(app, renderer, window, format)
}

pub(super) fn install_renderer_resources(
    app: &mut (impl WinitApp + ?Sized),
    renderer: &mut WgpuRenderer,
    window: WindowId,
    format: wgpu::TextureFormat,
) -> Result<(), WinitError> {
    app.on_renderer_ready(&mut WgpuContext {
        renderer,
        window,
        format,
    })
    .map_err(WinitError::Application)
}

/// Application code inside a complete-output winit runner.
///
/// The application owns its Dockspace and panes. `update` must return the exact
/// output of its owned egui run; the runner does not start a second egui run.
/// The desktop runner may borrow the application; the browser runner owns it
/// because browser event dispatch continues after startup returns.
pub trait WinitApp {
    /// Observes the ready renderer's backend before its first application update.
    ///
    /// Browser fallback and recovery can call this again for a replacement
    /// renderer. The label is suitable for display and may repeat after recovery.
    fn renderer_backend_ready(&mut self, _backend: &'static str) {}

    /// Installs application GPU resources before the first update for a device and color format.
    ///
    /// The browser runner calls this again for a replacement device after WebGL2
    /// fallback or restoration. Surface recovery also calls it again if the
    /// color format changes. Rebuild device- and format-specific pipelines and
    /// texture registrations each time. An error stops startup or recovery.
    fn on_renderer_ready(&mut self, _gpu: &mut WgpuContext<'_>) -> AppResult<()> {
        Ok(())
    }

    /// Optionally adjusts input before application timing begins.
    fn prepare_input(&mut self, _input: &mut RawInput) -> AppResult<()> {
        Ok(())
    }

    /// Produces one complete output, including its affine presentation receipt.
    fn update(&mut self, context: &Context, input: RawInput) -> AppResult<DockspaceOutput>;

    /// Applies commands or observes diagnostics after exact renderer settlement.
    fn frame_finished(&mut self, _frame: FrameReport<'_>) -> AppResult<FrameControl> {
        Ok(FrameControl::Continue)
    }
}
