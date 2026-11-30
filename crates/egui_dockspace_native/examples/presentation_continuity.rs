//! Finite real-renderer regression for blank frames while changing tabs and moving windows.
//! Pass `--single-pass` to exercise retention when egui cannot repeat its measurement pass.

use std::time::{Duration, Instant};

use dockspace::model::{
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, ItemId, RootId,
    SurfaceId,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::DockspaceSession;
use egui_dockspace::{DockStyle, PaneView};
use egui_dockspace_native::{
    NativeActionReceipt, NativeCommand, NativeDockspaceApp, NativeFrame, NativeMultiviewApp,
    NativeOutputKey, NativeRunOptions, NativeRuntimeError, current_native_output,
    run_native_multiview,
};
use winit::{dpi::LogicalSize, window::Window};

const SURFACE: SurfaceId = SurfaceId::new(1);
const FIRST: ItemId = ItemId::new(1);
const SECOND: ItemId = ItemId::new(2);

#[derive(Default)]
struct Panes {
    paint: Option<PanePaint>,
}

struct PanePaint {
    output: NativeOutputKey,
    pass: u64,
    bounds: egui::Rect,
}

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        Some(format!("Pane {}", item.get()).into())
    }

    fn native_drag_preview_ui(&self, item: ItemId, ui: &mut egui::Ui) {
        ui.heading(format!("Visible pane {}", item.get()));
    }

    fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> egui_dockspace::PaneResponse {
        let context = ui.ctx();
        if let Some(output) = current_native_output(context) {
            self.paint = Some(PanePaint {
                output,
                pass: context.cumulative_pass_nr(),
                bounds: ui.max_rect(),
            });
        }
        ui.heading(format!("Visible pane {}", item.get()));
        egui_dockspace::PaneResponse::default()
    }
}

#[derive(Clone, Copy)]
struct HostRegion {
    output: NativeOutputKey,
    pass: u64,
    bounds: egui::Rect,
}

struct ContinuityApp {
    dockspace: NativeDockspaceApp<Panes>,
    started: Option<Instant>,
    region: Option<HostRegion>,
    seen_content: bool,
    spacer: bool,
    selections: usize,
    pending: Option<(ItemId, NativeActionReceipt)>,
    moves: usize,
    moving_to: Option<egui::Pos2>,
    layout_changes: usize,
}

impl NativeMultiviewApp for ContinuityApp {
    type Panes = Panes;

    fn dockspace(&self) -> &NativeDockspaceApp<Self::Panes> {
        &self.dockspace
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut NativeFrame<'_>) {
        assert!(self.started.get_or_insert_with(Instant::now).elapsed() < Duration::from_secs(15));
        let output = current_native_output(ui.ctx()).expect("native root output");
        let first_pass = self.region.is_none_or(|region| region.output != output);
        if first_pass {
            self.check_previous_output();
            self.spacer = self.layout_changes % 2 == 1;
        }
        if self.spacer {
            ui.add_space(80.0);
        }
        self.region = Some(HostRegion {
            output,
            pass: ui.ctx().cumulative_pass_nr(),
            bounds: ui.available_rect_before_wrap(),
        });
        frame.show(ui);
        if !first_pass {
            return;
        }
        assert!(self.dockspace.error_kind().is_none());
        if let Some((target, receipt)) = &self.pending {
            let status = match receipt.try_recv() {
                Ok(status) => Some(status),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    panic!("selection receipt disconnected before completion")
                }
            };
            if let Some(status) = status {
                assert!(status.is_ok(), "selection failed: {status:?}");
                assert_eq!(
                    self.dockspace
                        .with_view(|view| view.item(*target).unwrap().is_active()),
                    true,
                );
                self.pending = None;
            }
        }
        if let Some(position) = self.moving_to
            && ui
                .input(|input| input.viewport().outer_rect)
                .is_some_and(|rect| rect.min.distance(position) < 1.0)
        {
            self.moving_to = None;
        }
        if self.seen_content
            && self.pending.is_none()
            && self.moving_to.is_none()
            && self.dockspace.is_quiescent()
        {
            if self.selections < 10 {
                let target = if self.selections % 2 == 0 {
                    SECOND
                } else {
                    FIRST
                };
                let receipt = self
                    .dockspace
                    .request_command(NativeCommand::SelectItem { item: target })
                    .unwrap();
                self.selections += 1;
                self.pending = Some((target, receipt));
            } else if self.moves < 10 {
                let position = if self.moves % 2 == 0 {
                    egui::pos2(80.0, 80.0)
                } else {
                    egui::pos2(120.0, 120.0)
                };
                self.moves += 1;
                self.moving_to = Some(position);
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::OuterPosition(position));
            } else if self.layout_changes < 4 {
                self.layout_changes += 1;
            } else {
                eprintln!(
                    "presentation-continuity: ten tab selections, ten window moves and four host layout changes without a blank frame or stale pane geometry"
                );
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
            }
        }
        ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
    }
}

impl ContinuityApp {
    fn check_previous_output(&mut self) {
        let Some(region) = self.region else { return };
        let painted = self.dockspace.with_panes(|panes| {
            panes
                .paint
                .as_ref()
                .filter(|paint| paint.output == region.output && paint.pass == region.pass)
                .map(|paint| paint.bounds)
        });
        if let Some(bounds) = painted {
            assert!(
                region.bounds.contains_rect(bounds),
                "pane geometry must follow the current host Ui: {bounds:?} outside {:?}",
                region.bounds,
            );
        }
        if self.dockspace.is_surface_presented(SURFACE) && self.dockspace.is_quiescent() {
            assert!(
                !self.seen_content || painted.is_some(),
                "a settled visible dockspace must paint its content; selection {} produced an empty pass",
                self.selections,
            );
            self.seen_content |= painted.is_some();
        }
    }
}

fn main() -> Result<(), NativeRuntimeError> {
    let single_pass = std::env::args().any(|argument| argument == "--single-pass");
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(RootId::new(1), DockspaceNode::central_tabs([FIRST, SECOND])),
    )])
    .unwrap();
    let style = DockStyle::default();
    let session = DockspaceSession::from_layout_with_presentation_config(
        layout,
        DockPolicy::default(),
        style.presentation_config().unwrap(),
    )
    .unwrap();
    let dockspace = NativeDockspaceApp::new(
        egui::Id::unique("presentation-continuity"),
        session,
        SURFACE,
        Panes::default(),
        style,
    )
    .unwrap();
    let options = NativeRunOptions {
        window: Window::default_attributes()
            .with_title("Dockspace presentation continuity regression")
            .with_inner_size(LogicalSize::new(640.0, 480.0)),
        ..Default::default()
    };
    let context = egui::Context::default();
    if single_pass {
        context.options_mut(|options| options.max_passes = 1.try_into().unwrap());
    }
    let mut app = ContinuityApp {
        dockspace,
        started: None,
        region: None,
        seen_content: false,
        spacer: false,
        selections: 0,
        pending: None,
        moves: 0,
        moving_to: None,
        layout_changes: 0,
    };
    run_native_multiview(options, context, &mut app)
}
