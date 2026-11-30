//! Present the balanced product layout and transfer one of its tabs to a real child.

use std::{
    error::Error,
    num::NonZeroUsize,
    sync::mpsc::TryRecvError,
    time::{Duration, Instant},
};

use dockspace::{
    geometry::PhysicalRect,
    model::{
        DockMoveSource, DockMoveTarget, DockspaceLayout, DockspaceNode, DockspaceRootLayout,
        DockspaceSurfaceLayout, NativeWindowPlacement, RootId, SurfaceId,
    },
    policy::DockPolicy,
    runtime::{
        DockspaceSession,
        native::{
            NativeInputStorageLimit, NativeProducerStorageLimit, NativeReportStorageLimit,
            NativeSurfacePlacement,
        },
    },
};
use egui::{Context, Ui, ViewportCommand, ViewportId, WidgetText};
use egui_dockspace::{
    DockStyle, DockspaceActionStatus, ItemId, PaneResponse, PaneView, SurfacePresentationResult,
};
use egui_dockspace_native::{
    NativeActionReceipt, NativeActionStatus, NativeCommand, NativeDockspaceApp, NativeFrame,
    NativeFrameReport, NativeMultiviewApp, NativeOutputKey, NativeRunOptions, NativeStorageLimit,
    current_native_output, run_native_multiview,
};

#[path = "../../egui-product-harness/examples/product/fixture.rs"]
mod product_fixture;
use product_fixture::{SURFACE, balanced_node, draw_content};

const TAB: ItemId = ItemId::new(1);
const PAIRED_SURFACES: [SurfaceId; 2] = [SurfaceId::new(2), SurfaceId::new(3)];

fn product_layout() -> DockspaceLayout {
    let main = DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(RootId::new(1), balanced_node(0, 16, 0).unwrap()),
    );
    let companions = PAIRED_SURFACES.into_iter().map(|surface| {
        DockspaceSurfaceLayout::new(
            surface,
            DockspaceRootLayout::new(
                RootId::new(surface.get()),
                DockspaceNode::tabs([ItemId::new(surface.get() + 100)]),
            ),
        )
    });
    DockspaceLayout::new(std::iter::once(main).chain(companions)).unwrap()
}

fn product_placements() -> [NativeSurfacePlacement; 3] {
    [SURFACE, PAIRED_SURFACES[0], PAIRED_SURFACES[1]].map(|surface| {
        let main = surface == SURFACE;
        let width = if main { 560.0 } else { 190.0 };
        let height = if main { 480.0 } else { 200.0 };
        let left = if main { 0.0 } else { 580.0 };
        let top = if surface == PAIRED_SURFACES[1] {
            220.0
        } else {
            0.0
        };
        NativeSurfacePlacement::new(
            surface,
            dockspace::geometry::LogicalSize::new(width, height).unwrap(),
            dockspace::geometry::PhysicalPoint::new(left, top).unwrap(),
            dockspace::geometry::ScaleFactor::new(1.0).unwrap(),
            PhysicalRect::new(left, top, width, height).unwrap(),
        )
    })
}

#[derive(Default)]
struct Panes {
    child_output: Option<NativeOutputKey>,
}

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<WidgetText> {
        Some(format!("Pane {}", item.get()).into())
    }

    fn ui(&mut self, item: ItemId, ui: &mut Ui) -> PaneResponse {
        draw_content(ui);
        if item == TAB && ui.ctx().viewport_id() != ViewportId::ROOT {
            self.child_output = current_native_output(ui.ctx());
        }
        PaneResponse::default()
    }
}

struct Product {
    dockspace: NativeDockspaceApp<Panes>,
    deadline: Instant,
    root: Option<NativeOutputKey>,
    transfer: Transfer,
    child_presented: bool,
}

enum Transfer {
    WaitingForRoot,
    Requested(NativeActionReceipt),
    Accepted,
}

impl NativeMultiviewApp for Product {
    type Panes = Panes;

    fn dockspace(&self) -> &NativeDockspaceApp<Panes> {
        &self.dockspace
    }

    fn ui(&mut self, ui: &mut Ui, frame: &mut NativeFrame<'_>) {
        assert!(
            Instant::now() < self.deadline,
            "native product did not settle"
        );
        frame.show_root_surfaces(ui, &product_placements());
        match &self.transfer {
            Transfer::WaitingForRoot if self.root.is_some() => {
                let placement = NativeWindowPlacement::new(
                    PhysicalRect::new(720.0, 80.0, 420.0, 360.0).unwrap(),
                );
                let request = self
                    .dockspace
                    .request_command(NativeCommand::Move {
                        source: DockMoveSource::Item(TAB),
                        target: DockMoveTarget::Native {
                            placement: Some(placement),
                        },
                    })
                    .expect("queue native product transfer");
                self.transfer = Transfer::Requested(request);
            }
            Transfer::Requested(receipt) => match receipt.try_recv() {
                Ok(Ok(NativeActionStatus::Dock(DockspaceActionStatus::Requested { .. }))) => {
                    self.transfer = Transfer::Accepted;
                }
                Err(TryRecvError::Empty) => {}
                result => panic!("native product transfer failed: {result:?}"),
            },
            _ => {}
        }
        if self.child_presented
            && matches!(self.transfer, Transfer::Accepted)
            && self.dockspace.is_quiescent()
        {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        } else {
            ui.ctx().request_repaint_after(Duration::from_millis(20));
        }
    }

    fn frame_finished(&mut self, report: NativeFrameReport) {
        if report.presentation != SurfacePresentationResult::Presented {
            return;
        }
        if report.output.viewport_id() == ViewportId::ROOT {
            if self.root.is_none() {
                for surface in [SURFACE, PAIRED_SURFACES[0], PAIRED_SURFACES[1]] {
                    assert!(
                        self.dockspace.is_surface_presented(surface),
                        "first output callback preceded settlement of {surface:?}"
                    );
                }
                self.root = Some(report.output);
            }
        } else {
            assert_ne!(self.root.unwrap().window_id(), report.output.window_id());
            let tab_output = self.dockspace.with_panes(|panes| panes.child_output);
            assert_eq!(tab_output, Some(report.output));
            let surface = self
                .dockspace
                .with_view(|view| view.item(TAB).unwrap().surface());
            assert_ne!(surface, SURFACE);
            assert!(self.dockspace.is_surface_presented(surface));
            self.child_presented = true;
        }
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut policy = DockPolicy::default();
    policy.set_allow_native_surfaces(true);
    let style = DockStyle::default();
    let session = DockspaceSession::from_layout_with_presentation_config(
        product_layout(),
        policy,
        style.presentation_config()?,
    )?;
    let mut product = Product {
        dockspace: NativeDockspaceApp::new_with_storage_limit(
            egui::Id::unique("native-product"),
            session,
            SURFACE,
            Panes::default(),
            style,
            Default::default(),
            two_record_storage()?,
        )?,
        deadline: Instant::now() + Duration::from_secs(30),
        root: None,
        transfer: Transfer::WaitingForRoot,
        child_presented: false,
    };
    let mut options = NativeRunOptions::default();
    options.window = options.window.with_title("Dockspace native product");
    run_native_multiview(options, Context::default(), &mut product)?;
    assert!(product.child_presented && product.dockspace.is_shutdown_drained());
    println!("native-product: PASS; balanced layout, presented child and shutdown");
    Ok(())
}

fn two_record_storage() -> Result<NativeStorageLimit, egui_dockspace_native::NativeRuntimeError> {
    let slots = |count| NonZeroUsize::new(count).unwrap();
    let input = NativeInputStorageLimit::new(slots(2), 128 * 1024)
        .with_producer_storage_limit(NativeProducerStorageLimit::new(
            slots(16),
            slots(8),
            128 * 1024,
        ))
        .with_report_storage_limit(NativeReportStorageLimit::new(
            slots(64),
            slots(16),
            256 * 1024,
        ));
    NativeStorageLimit::new(input, 512 * 1024, 6, 4)
}
