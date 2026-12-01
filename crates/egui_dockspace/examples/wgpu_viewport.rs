//! An animated WGPU cube inside a dockable egui pane.
//!
//! Run with `cargo run -p egui_dockspace --example wgpu_viewport --features wgpu --locked`.

use std::{error::Error, time::Instant};

use egui_dockspace::{
    Dockspace, DockspaceLayout, DockspaceNode, DockspaceOutput, DockspaceRootLayout,
    DockspaceSurfaceLayout, ItemId, PaneResponse, PaneView, RootId, SurfaceId, egui,
    policy::{CloseCapability, DockPolicy},
    winit::{
        AppResult, NativeOptions, WgpuContext, WinitApp, egui_wgpu, run_native_with_renderer, wgpu,
    },
};

#[path = "wgpu_viewport/cube.rs"]
mod cube;

const VIEWPORT: ItemId = ItemId::new(1);
const NOTES: ItemId = ItemId::new(2);

fn main() -> Result<(), Box<dyn Error>> {
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SurfaceId::new(1),
        DockspaceRootLayout::new(
            RootId::new(1),
            DockspaceNode::central_tabs([VIEWPORT, NOTES]),
        ),
    )])?;
    let mut policy = DockPolicy::default();
    policy.set_close_capability(CloseCapability::Disabled);
    let mut app = ViewportApp {
        dockspace: Dockspace::builder("wgpu-viewport", layout)
            .policy(policy)
            .build()?,
        panes: ViewportPanes {
            started_at: Instant::now(),
        },
    };
    let options = NativeOptions::default()
        .with_title("Dockspace WGPU Viewport")
        .with_inner_size(960.0, 680.0)
        .with_renderer_options(egui_wgpu::RendererOptions {
            msaa_samples: 4,
            depth_stencil_format: Some(wgpu::TextureFormat::Depth24PlusStencil8),
            ..Default::default()
        });
    run_native_with_renderer(options, egui::Context::default(), &mut app)?;
    Ok(())
}

struct ViewportApp {
    dockspace: Dockspace,
    panes: ViewportPanes,
}

impl WinitApp for ViewportApp {
    fn on_renderer_ready(&mut self, gpu: &mut WgpuContext<'_>) -> AppResult<()> {
        let depth_format = gpu
            .depth_stencil_format()
            .ok_or("the WGPU viewport requires a depth attachment")?;
        let cube = cube::CubeResources::new(
            gpu.device(),
            gpu.surface_format(),
            gpu.sample_count(),
            depth_format,
        );
        gpu.callback_resources().insert(cube);
        Ok(())
    }

    fn update(
        &mut self,
        context: &egui::Context,
        input: egui::RawInput,
    ) -> AppResult<DockspaceOutput> {
        let (output, _) = self.dockspace.run(context, input, &mut self.panes)?;
        Ok(output)
    }
}

struct ViewportPanes {
    started_at: Instant,
}

impl PaneView for ViewportPanes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        match item {
            VIEWPORT => Some("3D Viewport".into()),
            NOTES => Some("Notes".into()),
            _ => None,
        }
    }

    fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> PaneResponse {
        match item {
            VIEWPORT => {
                let rect = ui.available_rect_before_wrap();
                if !rect.is_positive() {
                    return PaneResponse::default();
                }
                let response = ui.allocate_rect(rect, egui::Sense::hover());
                if ui.opacity() > 0.0 && ui.is_rect_visible(rect) {
                    // egui-wgpu uses this painter's clip as the render pass scissor.
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, 0.0, egui::Color32::from_rgb(23, 28, 38));
                    painter.add(egui_wgpu::Callback::new_paint_callback(
                        rect,
                        cube::CubeCallback {
                            elapsed: self.started_at.elapsed().as_secs_f32(),
                            size: rect.size(),
                        },
                    ));
                    ui.ctx().request_repaint();
                }
                PaneResponse::from(&response)
            }
            NOTES => PaneResponse::from(&ui.label(
                "Drag the 3D Viewport tab to dock it. Hold Shift while dragging to float it inside the window.",
            )),
            _ => PaneResponse::default(),
        }
    }
}
