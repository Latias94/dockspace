use std::sync::Arc;

use egui_wgpu::{WgpuError, wgpu};
use winit::{dpi::PhysicalSize, window::Window};

use super::{
    DropReason, attachments::FrameAttachments, effective_screen_descriptor, log_gpu_diagnostic,
    preferred_frame_latency, select_opaque_alpha_mode, unsupported_configuration,
};

pub(super) struct SurfaceState {
    pub(super) surface: Option<wgpu::Surface<'static>>,
    pub(super) config: wgpu::SurfaceConfiguration,
    pub(super) needs_reconfigure: bool,
    pub(super) drop_reason: Option<DropReason>,
    size: Option<PhysicalSize<u32>>,
    clear_color: wgpu::Color,
    requested_present_mode: wgpu::PresentMode,
    renderer_options: egui_wgpu::RendererOptions,
    attachments: Option<FrameAttachments>,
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
        device: &wgpu::Device,
        clear_color: egui::Color32,
        present_mode: wgpu::PresentMode,
        renderer_options: egui_wgpu::RendererOptions,
    ) -> Result<Self, WgpuError> {
        let config = surface_config(&surface, adapter, present_mode, None)?;
        FrameAttachments::validate(adapter, device, config.format, renderer_options)?;
        let [r, g, b, a] = egui::Rgba::from(clear_color).to_array().map(f64::from);
        Ok(Self {
            surface: Some(surface),
            config,
            needs_reconfigure: true,
            drop_reason: None,
            size: None,
            clear_color: wgpu::Color { r, g, b, a },
            requested_present_mode: present_mode,
            renderer_options,
            attachments: None,
        })
    }

    pub(super) fn attachments(&mut self, device: &wgpu::Device) -> &FrameAttachments {
        let Self {
            config,
            renderer_options,
            attachments,
            ..
        } = self;
        if attachments
            .as_ref()
            .is_some_and(|views| !views.matches(config))
        {
            *attachments = None;
        }
        attachments.get_or_insert_with(|| FrameAttachments::new(device, config, *renderer_options))
    }

    pub(super) fn resize(&mut self, size: PhysicalSize<u32>) {
        self.size = Some(size);
        // A zero-sized window can resume at the same dimensions it had before.
        self.needs_reconfigure |= size.width == 0 || size.height == 0;
    }

    pub(super) fn ensure_surface(
        &mut self,
        instance: &wgpu::Instance,
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        window: &Arc<Window>,
    ) -> Result<(), DropReason> {
        if self.surface.is_some() {
            return Ok(());
        }
        let size = self.size.unwrap_or_else(|| window.inner_size());
        if size.width == 0 || size.height == 0 {
            return Err(DropReason::ZeroSized);
        }
        // Recreate while the window still has its normal native view. A host
        // can temporarily detach that view when acquiring the drawable.
        let replacement = instance
            .create_surface(Arc::clone(window))
            .map_err(WgpuError::from)
            .and_then(|surface| {
                let config = surface_config(
                    &surface,
                    adapter,
                    self.requested_present_mode,
                    Some(self.config.format),
                )?;
                FrameAttachments::validate(adapter, device, config.format, self.renderer_options)?;
                Ok((config, surface))
            });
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
        Ok(())
    }

    pub(super) fn acquire(
        &mut self,
        device: &wgpu::Device,
        window: &Window,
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
        let surface = self.surface.as_ref().ok_or(DropReason::RecreationFailed)?;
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
    present_mode: wgpu::PresentMode,
    prior_format: Option<wgpu::TextureFormat>,
) -> Result<wgpu::SurfaceConfiguration, WgpuError> {
    if !adapter.is_surface_supported(surface) {
        return Err(WgpuError::NoSurfaceFormatsAvailable);
    }
    let capabilities = surface.get_capabilities(adapter);
    // Keep per-format callback resources available across surface recreation.
    let format = match prior_format.filter(|format| capabilities.formats.contains(format)) {
        Some(format) => format,
        None => egui_wgpu::preferred_framebuffer_format(&capabilities.formats)?,
    };
    if !matches!(
        present_mode,
        wgpu::PresentMode::AutoVsync | wgpu::PresentMode::AutoNoVsync
    ) && !capabilities.present_modes.contains(&present_mode)
    {
        return Err(unsupported_configuration(format_args!(
            "surface does not support {present_mode:?} presentation"
        )));
    }
    Ok(wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        color_space: wgpu::SurfaceColorSpace::Auto,
        width: 1,
        height: 1,
        present_mode,
        desired_maximum_frame_latency: preferred_frame_latency(cfg!(target_os = "ios")),
        alpha_mode: select_opaque_alpha_mode(&capabilities.alpha_modes),
        view_formats: vec![format],
    })
}
