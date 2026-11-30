//! Finite application-command journeys over real native viewports.

use std::time::{Duration, Instant};

use dockspace::geometry::PhysicalRect;
use dockspace::model::{
    DockMoveSource, DockMoveTarget, DockspaceActionOutcome, DockspaceActionRejection,
    NativeWindowPlacement, SurfaceId, TabGroupDockMode,
};
use egui::{Context, ViewportCommand, ViewportId};
use egui_dockspace::{DockspaceActionStatus, SurfacePresentationResult};
use egui_dockspace_native::{
    NativeActionReceipt, NativeActionStatus, NativeCommand, NativeFrame, NativeFrameReport,
    NativeMultiviewApp, NativeOutputKey, current_native_output,
};

use super::{App, DockPlacement, ITEMS, Panes, PreparedTabsGroup, ROOT};

#[derive(Debug)]
enum Phase {
    Root,
    RejectStale(NativeActionReceipt),
    Create {
        index: usize,
        receipt: NativeActionReceipt,
    },
    Present {
        index: usize,
        surface: SurfaceId,
    },
    Resize,
    Zoom,
    RestoreZoom,
    Fail,
    Injected,
    DockBack {
        index: usize,
        receipt: NativeActionReceipt,
    },
    Retire {
        index: usize,
    },
    Done,
}

#[derive(Clone, Copy)]
struct RootGeometry {
    output: NativeOutputKey,
    inner_rect: Option<egui::Rect>,
    zoom: f32,
}

pub(super) struct Journey {
    pub(super) app: App,
    pub(super) outcome: Option<Result<(), String>>,
    phase: Phase,
    fail: bool,
    stale: Option<PreparedTabsGroup>,
    deadline: Instant,
    children: [Option<SurfaceId>; 2],
    pending_geometry: Option<RootGeometry>,
    presented_geometry: Option<RootGeometry>,
}

impl Journey {
    pub(super) fn new(app: App, fail: bool, stale: Option<PreparedTabsGroup>) -> Self {
        Self {
            app,
            outcome: None,
            phase: Phase::Root,
            fail,
            stale,
            deadline: Instant::now() + Duration::from_secs(25),
            children: [None; 2],
            pending_geometry: None,
            presented_geometry: None,
        }
    }

    pub(super) fn injected_invalid_roster(&self) -> bool {
        matches!(self.phase, Phase::Injected)
    }

    fn advance(&mut self, context: &Context) -> Result<(), String> {
        if Instant::now() >= self.deadline {
            return Err(format!(
                "timed out in {:?}; pending={:?}",
                self.phase,
                self.app.pending_work()
            ));
        }
        match self.phase {
            Phase::Root if self.app.is_surface_presented(ROOT) => {
                self.phase = if let Some(group) = self.stale.take() {
                    Phase::RejectStale(self.move_command(
                        DockMoveSource::Tabs(group),
                        DockMoveTarget::Dock {
                            placement: DockPlacement::After(ITEMS[0]),
                            mode: TabGroupDockMode::MergeTabs,
                        },
                    )?)
                } else {
                    self.create(1)?
                };
            }
            Phase::RejectStale(ref receipt) => {
                if let Some(status) = poll(receipt)? {
                    if status
                        != NativeActionStatus::Dock(DockspaceActionStatus::Rejected(
                            DockspaceActionRejection::Conflict,
                        ))
                    {
                        return Err(format!("foreign capability returned {status:?}"));
                    }
                    self.phase = self.create(1)?;
                }
            }
            Phase::Create { index, ref receipt } => {
                if let Some(status) = poll(receipt)? {
                    match status {
                        NativeActionStatus::Dock(DockspaceActionStatus::Requested {
                            outcome:
                                DockspaceActionOutcome::NativeRootTearOffRequested {
                                    target_surface,
                                    items,
                                    ..
                                },
                            ..
                        }) if items == [ITEMS[index]] => {
                            self.children[index - 1] = Some(target_surface);
                            self.phase = Phase::Present {
                                index,
                                surface: target_surface,
                            };
                        }
                        NativeActionStatus::Dock(DockspaceActionStatus::Stale { .. }) => {
                            self.phase = self.create(index)?;
                        }
                        _ => return Err(format!("native creation returned {status:?}")),
                    }
                }
            }
            Phase::Present { index, surface }
                if self.app.is_surface_presented(surface) && self.app.is_quiescent() =>
            {
                if !self.item_is_on(index, surface) {
                    return Err(format!(
                        "first-live Child {surface:?} did not acquire {:?}",
                        ITEMS[index]
                    ));
                }
                if index == 1 {
                    self.phase = self.create(2)?;
                } else {
                    let viewport_count = context.input(|input| input.raw.viewports.len());
                    if viewport_count != 3 {
                        return Err(format!(
                            "expected Root and two real Child viewports, found {viewport_count}"
                        ));
                    }
                    context.send_viewport_cmd(ViewportCommand::InnerSize(egui::vec2(680.0, 480.0)));
                    self.phase = Phase::Resize;
                }
            }
            Phase::Resize
                if self.presented_geometry.is_some_and(|geometry| {
                    geometry.inner_rect.is_some_and(|rect| {
                        (rect.width() - 680.0).abs() < 2.0 && (rect.height() - 480.0).abs() < 2.0
                    })
                }) =>
            {
                context.set_zoom_factor(1.25);
                self.phase = Phase::Zoom;
            }
            Phase::Zoom if self.zoom_presented(1.25) => {
                context.set_zoom_factor(1.0);
                self.phase = Phase::RestoreZoom;
            }
            Phase::RestoreZoom if self.zoom_presented(1.0) => {
                self.phase = if self.fail {
                    Phase::Fail
                } else {
                    self.dock_back(1)?
                };
            }
            Phase::DockBack { index, ref receipt } => match poll(receipt)? {
                Some(NativeActionStatus::Dock(DockspaceActionStatus::Applied(
                    DockspaceActionOutcome::Docked { item, .. },
                ))) if item == ITEMS[index] => self.phase = Phase::Retire { index },
                Some(NativeActionStatus::Dock(DockspaceActionStatus::Stale { .. })) => {
                    self.phase = self.dock_back(index)?
                }
                Some(status) => return Err(format!("fresh docking returned {status:?}")),
                None => {}
            },
            Phase::Retire { index } if self.app.is_quiescent() && self.item_is_on(index, ROOT) => {
                let child = self.children[index - 1].expect("redock follows child creation");
                let viewport_count = context.input(|input| input.raw.viewports.len());
                if !self.app.is_surface_presented(child) && viewport_count == 3 - index {
                    if index == 1 {
                        self.phase = self.dock_back(2)?;
                    } else {
                        self.finish(context, Ok(()));
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn item_is_on(&self, index: usize, surface: SurfaceId) -> bool {
        self.app.with_view(|view| {
            view.item(ITEMS[index])
                .is_some_and(|item| item.surface() == surface)
        })
    }

    fn zoom_presented(&self, zoom: f32) -> bool {
        self.app.is_quiescent()
            && self
                .presented_geometry
                .is_some_and(|geometry| (geometry.zoom - zoom).abs() < 0.001)
    }

    fn create(&self, index: usize) -> Result<Phase, String> {
        let x = if index == 1 { 200.0 } else { 280.0 };
        let placement =
            NativeWindowPlacement::new(PhysicalRect::new(x, 120.0, 360.0, 260.0).unwrap());
        Ok(Phase::Create {
            index,
            receipt: self.move_command(
                DockMoveSource::Item(ITEMS[index]),
                DockMoveTarget::Native {
                    placement: Some(placement),
                },
            )?,
        })
    }

    fn dock_back(&self, index: usize) -> Result<Phase, String> {
        Ok(Phase::DockBack {
            index,
            receipt: self.move_command(
                DockMoveSource::Item(ITEMS[index]),
                DockMoveTarget::Dock {
                    placement: DockPlacement::After(ITEMS[0]),
                    mode: TabGroupDockMode::MergeTabs,
                },
            )?,
        })
    }

    fn move_command(
        &self,
        source: DockMoveSource,
        target: DockMoveTarget,
    ) -> Result<NativeActionReceipt, String> {
        self.app
            .request_command(NativeCommand::Move { source, target })
            .map_err(|error| error.to_string())
    }

    fn finish(&mut self, context: &Context, result: Result<(), String>) {
        self.outcome = Some(result);
        self.phase = Phase::Done;
        context.send_viewport_cmd(ViewportCommand::Close);
    }
}

impl NativeMultiviewApp for Journey {
    type Panes = Panes;

    fn dockspace(&self) -> &App {
        &self.app
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut NativeFrame<'_>) {
        if matches!(self.phase, Phase::Fail | Phase::Injected) {
            // This roster omits the fixed Root surface after two real Child presentations.
            let _texture = ui.ctx().load_texture(
                "invalid composition texture",
                egui::ColorImage::filled([1, 1], egui::Color32::WHITE),
                egui::TextureOptions::NEAREST,
            );
            frame.show_root_surfaces(ui, &[]);
            self.phase = Phase::Injected;
            return;
        }
        frame.show(ui);
        self.pending_geometry = current_native_output(ui.ctx()).map(|output| RootGeometry {
            output,
            inner_rect: ui.input(|input| input.viewport().inner_rect),
            zoom: ui.ctx().zoom_factor(),
        });
        if matches!(self.phase, Phase::Done) {
            return;
        }
        if let Err(error) = self.advance(ui.ctx()) {
            self.finish(ui.ctx(), Err(error));
        }
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }

    fn frame_finished(&mut self, report: NativeFrameReport) {
        if report.output.viewport_id() == ViewportId::ROOT
            && let Some(geometry) = self.pending_geometry.take()
            && geometry.output == report.output
            && report.presentation == SurfacePresentationResult::Presented
        {
            self.presented_geometry = Some(geometry);
        }
    }
}

fn poll(receipt: &NativeActionReceipt) -> Result<Option<NativeActionStatus>, String> {
    match receipt.try_recv() {
        Ok(status) => status.map(Some).map_err(|error| error.to_string()),
        Err(std::sync::mpsc::TryRecvError::Empty) => Ok(None),
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            Err("native runtime ended before the command settled".into())
        }
    }
}
