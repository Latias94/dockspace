use std::sync::Arc;

use egui_wgpu::{WgpuError, wgpu};
use winit::{dpi::PhysicalSize, window::Window};

use super::{
    DropReason, effective_screen_descriptor, log_gpu_diagnostic, preferred_frame_latency,
    select_opaque_alpha_mode,
};

pub(super) struct SurfaceState {
    pub(super) surface: Option<wgpu::Surface<'static>>,
    pub(super) config: wgpu::SurfaceConfiguration,
    pub(super) needs_reconfigure: bool,
    pub(super) drop_reason: Option<DropReason>,
    size: Option<PhysicalSize<u32>>,
    clear_color: wgpu::Color,
}

pub(super) struct AcquiredFrame {
    pub(super) texture: wgpu::SurfaceTexture,
    pub(super) format: wgpu::TextureFormat,
    pub(super) clear_color: wgpu::Color,
    pub(super) screen_descriptor: egui_wgpu::ScreenDescriptor,
}

impl SurfaceState {
    pub(super) fn new(
        surface: wgpu::Surface<'static>,
        adapter: &wgpu::Adapter,
        clear_color: egui::Color32,
    ) -> Result<Self, WgpuError> {
        let config = surface_config(&surface, adapter)?;
        let [r, g, b, a] = egui::Rgba::from(clear_color).to_array().map(f64::from);
        Ok(Self {
            surface: Some(surface),
            config,
            needs_reconfigure: true,
            drop_reason: None,
            size: None,
            clear_color: wgpu::Color { r, g, b, a },
        })
    }

    pub(super) fn resize(&mut self, size: PhysicalSize<u32>) {
        self.size = Some(size);
        // A zero-sized window can resume at the same dimensions it had before.
        self.needs_reconfigure |= size.width == 0 || size.height == 0;
    }

    pub(super) fn acquire(
        &mut self,
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        window: &Arc<Window>,
        pixels_per_point: f32,
        acquire: impl FnOnce(&wgpu::Surface<'_>) -> wgpu::CurrentSurfaceTexture,
    ) -> Result<AcquiredFrame, DropReason> {
        let size = self.size.unwrap_or_else(|| window.inner_size());
        let screen_descriptor = effective_screen_descriptor(
            size,
            device.limits().max_texture_dimension_2d,
            pixels_per_point,
        )
        .ok_or(DropReason::ZeroSized)?;
        let [width, height] = screen_descriptor.size_in_pixels;
        // A host may temporarily detach the window's view inside `acquire`.
        // Set up the surface while the native handle still has its normal view hierarchy.
        if self.surface.is_none() {
            let replacement = instance
                .create_surface(Arc::clone(window))
                .map_err(WgpuError::from)
                .and_then(|surface| Ok((surface_config(&surface, adapter)?, surface)));
            let (config, surface) = replacement.map_err(|error| {
                log_gpu_diagnostic(
                    true,
                    &format!("Failed to recreate the dockspace surface: {error}"),
                );
                DropReason::RecreationFailed
            })?;
            self.config = config;
            self.surface = Some(surface);
            self.needs_reconfigure = true;
        }
        let surface = self
            .surface
            .as_ref()
            .expect("the surface was created above");
        if self.needs_reconfigure || self.config.width != width || self.config.height != height {
            self.config.width = width;
            self.config.height = height;
            surface.configure(device, &self.config);
            self.needs_reconfigure = false;
        }
        let texture = match acquire(surface) {
            wgpu::CurrentSurfaceTexture::Success(texture) => texture,
            wgpu::CurrentSurfaceTexture::Suboptimal(texture) => {
                // Wait until this texture has been presented and released.
                self.needs_reconfigure = true;
                texture
            }
            wgpu::CurrentSurfaceTexture::Outdated => {
                self.needs_reconfigure = true;
                return Err(DropReason::Outdated);
            }
            wgpu::CurrentSurfaceTexture::Lost => {
                // Release the lost surface before creating a replacement next frame.
                self.surface = None;
                return Err(DropReason::Lost);
            }
            wgpu::CurrentSurfaceTexture::Timeout => return Err(DropReason::TimedOut),
            wgpu::CurrentSurfaceTexture::Occluded => return Err(DropReason::Occluded),
            wgpu::CurrentSurfaceTexture::Validation => return Err(DropReason::Validation),
        };
        Ok(AcquiredFrame {
            texture,
            format: self.config.format,
            clear_color: self.clear_color,
            screen_descriptor,
        })
    }
}

fn surface_config(
    surface: &wgpu::Surface<'_>,
    adapter: &wgpu::Adapter,
) -> Result<wgpu::SurfaceConfiguration, WgpuError> {
    if !adapter.is_surface_supported(surface) {
        return Err(WgpuError::NoSurfaceFormatsAvailable);
    }
    let capabilities = surface.get_capabilities(adapter);
    let format = egui_wgpu::preferred_framebuffer_format(&capabilities.formats)?;
    Ok(wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: 1,
        height: 1,
        present_mode: wgpu::PresentMode::AutoVsync,
        desired_maximum_frame_latency: preferred_frame_latency(cfg!(target_os = "ios")),
        alpha_mode: select_opaque_alpha_mode(&capabilities.alpha_modes),
        view_formats: vec![format],
    })
}
