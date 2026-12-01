use egui_wgpu::{RendererOptions, WgpuError, wgpu};

use super::unsupported_configuration;

pub(super) const fn sample_count(options: RendererOptions) -> u32 {
    if options.msaa_samples > 1 {
        options.msaa_samples
    } else {
        1
    }
}

/// Per-surface attachments shared by egui and the application's paint callbacks.
pub(super) struct FrameAttachments {
    extent: wgpu::Extent3d,
    format: wgpu::TextureFormat,
    msaa: Option<wgpu::TextureView>,
    depth_stencil: Option<(wgpu::TextureFormat, wgpu::TextureView)>,
}

impl FrameAttachments {
    pub(super) fn new(
        device: &wgpu::Device,
        config: &wgpu::SurfaceConfiguration,
        options: RendererOptions,
    ) -> Self {
        let extent = wgpu::Extent3d {
            width: config.width,
            height: config.height,
            depth_or_array_layers: 1,
        };
        let samples = sample_count(options);
        let view = |format, label| {
            device
                .create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: extent,
                    mip_level_count: 1,
                    sample_count: samples,
                    dimension: wgpu::TextureDimension::D2,
                    format,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                    view_formats: &[],
                })
                .create_view(&wgpu::TextureViewDescriptor::default())
        };
        Self {
            extent,
            format: config.format,
            msaa: (samples > 1).then(|| view(config.format, "dockspace multisampled color")),
            depth_stencil: options
                .depth_stencil_format
                .map(|format| (format, view(format, "dockspace depth/stencil"))),
        }
    }

    pub(super) fn matches(&self, config: &wgpu::SurfaceConfiguration) -> bool {
        self.extent.width == config.width
            && self.extent.height == config.height
            && self.format == config.format
    }

    pub(super) fn validate(
        adapter: &wgpu::Adapter,
        device: &wgpu::Device,
        color: wgpu::TextureFormat,
        options: RendererOptions,
    ) -> Result<(), WgpuError> {
        let features = device.features();
        let adapter_specific = features
            .contains(wgpu::Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
            || !adapter
                .get_downlevel_capabilities()
                .flags
                .contains(wgpu::DownlevelFlags::WEBGPU_TEXTURE_FORMAT_SUPPORT);
        validate_formats(color, options, features, |format| {
            if adapter_specific {
                adapter.get_texture_format_features(format)
            } else {
                format.guaranteed_format_features(features)
            }
        })
    }

    pub(super) fn color<'a>(
        &'a self,
        surface_view: &'a wgpu::TextureView,
        clear: wgpu::Color,
    ) -> wgpu::RenderPassColorAttachment<'a> {
        wgpu::RenderPassColorAttachment {
            view: self.msaa.as_ref().unwrap_or(surface_view),
            resolve_target: self.msaa.as_ref().map(|_| surface_view),
            depth_slice: None,
            ops: wgpu::Operations {
                load: wgpu::LoadOp::Clear(clear),
                store: if self.msaa.is_some() {
                    wgpu::StoreOp::Discard
                } else {
                    wgpu::StoreOp::Store
                },
            },
        }
    }

    pub(super) fn depth_stencil(&self) -> Option<wgpu::RenderPassDepthStencilAttachment<'_>> {
        let (format, view) = self.depth_stencil.as_ref()?;
        Some(wgpu::RenderPassDepthStencilAttachment {
            view,
            depth_ops: format.has_depth_aspect().then_some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(1.0),
                store: wgpu::StoreOp::Discard,
            }),
            stencil_ops: format.has_stencil_aspect().then_some(wgpu::Operations {
                load: wgpu::LoadOp::Clear(0),
                store: wgpu::StoreOp::Discard,
            }),
        })
    }
}

fn validate_formats(
    color: wgpu::TextureFormat,
    options: RendererOptions,
    features: wgpu::Features,
    format_features: impl Fn(wgpu::TextureFormat) -> wgpu::TextureFormatFeatures,
) -> Result<(), WgpuError> {
    let samples = sample_count(options);
    if samples > 1 {
        let color_features = format_features(color);
        if !color_features.flags.sample_count_supported(samples)
            || !color_features
                .flags
                .contains(wgpu::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE)
            || !color_features
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        {
            return Err(unsupported_configuration(format_args!(
                "{color:?} does not support {samples}x multisampled color rendering with resolve"
            )));
        }
    }
    if let Some(format) = options.depth_stencil_format {
        if !format.is_depth_stencil_format() || !features.contains(format.required_features()) {
            return Err(unsupported_configuration(format_args!(
                "{format:?} is not an enabled depth/stencil format"
            )));
        }
        let depth_features = format_features(format);
        if !depth_features.flags.sample_count_supported(samples)
            || !depth_features
                .allowed_usages
                .contains(wgpu::TextureUsages::RENDER_ATTACHMENT)
        {
            return Err(unsupported_configuration(format_args!(
                "{format:?} does not support a depth/stencil attachment with {samples} samples"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_pass_attachment_options_match_portable_format_capabilities() {
        use wgpu::{Features, TextureFormat};

        let features = Features::empty();
        let validate = |count, depth_stencil_format| {
            validate_formats(
                TextureFormat::Rgba8Unorm,
                RendererOptions {
                    msaa_samples: count,
                    depth_stencil_format,
                    ..Default::default()
                },
                features,
                |format| format.guaranteed_format_features(features),
            )
        };
        assert!(validate(0, None).is_ok());
        assert!(validate(4, Some(TextureFormat::Depth24Plus)).is_ok());
        assert!(validate(3, None).is_err());
        assert!(validate(1, Some(TextureFormat::Rgba8Unorm)).is_err());
        assert!(validate(1, Some(TextureFormat::Depth32FloatStencil8)).is_err());
    }
}
