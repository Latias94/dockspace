//! Exercise native root close policy and decisions from a painted application.

use std::{env, error::Error, io, sync::mpsc::TryRecvError, time::Duration};

use dockspace::{
    close::{CloseDecision, ClosePlanTarget, DeferredCloseDecision},
    model::{DockspaceLayout, DockspaceNode, ItemId, SurfaceId},
    policy::{CloseCapability, DockPolicy},
    runtime::{DockspaceActionStatus, DockspaceSession, paint::SurfacePresentationResult},
};
use egui_dockspace::{DockStyle, PaneResponse, PaneView};
use egui_dockspace_native::{
    NativeActionReceipt, NativeActionStatus, NativeCommand, NativeDockspaceApp, NativeFrame,
    NativeFrameReport, NativeMultiviewApp, NativeRunOptions, run_native_multiview,
};
use winit::{dpi::LogicalSize, window::Window};

const ROOT: SurfaceId = SurfaceId::new(1);
const PANE: ItemId = ItemId::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Case {
    Disabled,
    Locked,
    Veto,
    DeferredVeto,
    DeferredAllow,
    AutoAllow,
    DeferredShutdown,
}

impl Case {
    fn defers(self) -> bool {
        matches!(
            self,
            Self::DeferredVeto | Self::DeferredAllow | Self::DeferredShutdown
        )
    }

    fn accepts_without_cancelling(self) -> bool {
        matches!(self, Self::DeferredAllow | Self::AutoAllow)
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let case = match env::args().nth(1).as_deref() {
        Some("disabled") => Case::Disabled,
        Some("locked") => Case::Locked,
        Some("veto") => Case::Veto,
        Some("deferred-veto") => Case::DeferredVeto,
        Some("deferred-allow") => Case::DeferredAllow,
        Some("auto-allow") => Case::AutoAllow,
        Some("deferred-shutdown") => Case::DeferredShutdown,
        _ => return Err(io::Error::other("expected a root close case").into()),
    };
    let mut policy = DockPolicy::default();
    policy.set_arrangement_locked(case == Case::Locked);
    policy.set_close_capability(if case == Case::Disabled {
        CloseCapability::Disabled
    } else {
        CloseCapability::DeferredAllowed
    });
    let style = DockStyle::default();
    let session = DockspaceSession::from_layout_with_presentation_config(
        DockspaceLayout::single(DockspaceNode::central_tabs([PANE]))?,
        policy,
        style.presentation_config()?,
    )?;
    let dockspace = NativeDockspaceApp::new(
        egui::Id::unique("native-root-close-smoke"),
        session,
        ROOT,
        Panes,
        style,
    )?;
    let mut app = RootCloseSmoke {
        dockspace: if case == Case::Veto || case.defers() {
            dockspace.with_manual_native_close_decisions()
        } else {
            dockspace
        },
        case,
        phase: Phase::Boot,
        frames_presented: 0,
    };
    run_native_multiview(
        NativeRunOptions {
            window: Window::default_attributes()
                .with_title("Dockspace root close smoke")
                .with_inner_size(LogicalSize::new(480.0, 300.0)),
            centered: true,
            ..Default::default()
        },
        egui::Context::default(),
        &mut app,
    )?;
    assert!(matches!(app.phase, Phase::Passed));
    assert!(app.dockspace.is_shutdown_drained());
    assert!(app.dockspace.with_view(|view| view.item(PANE).is_some()));
    let progress = app.dockspace.close_progress();
    if case.accepts_without_cancelling() {
        assert_eq!(progress.requests_retained(), 1);
        assert_eq!(progress.cancellations_committed(), 0);
    } else {
        assert_eq!(progress.requests_retained(), 2);
        assert_eq!(progress.cancellations_committed(), 1);
    }
    println!("root close passed: {case:?}");
    Ok(())
}

struct Panes;

impl PaneView for Panes {
    fn title(&self, _: ItemId) -> Option<egui::WidgetText> {
        Some("Close policy".into())
    }

    fn ui(&mut self, _: ItemId, ui: &mut egui::Ui) -> PaneResponse {
        ui.label("Native close smoke");
        PaneResponse::default()
    }
}

enum Phase {
    Boot,
    AwaitPlan,
    AwaitDeferred,
    DeferredCommand(NativeActionReceipt, u32),
    AwaitCancellation,
    CancelledCommand(NativeActionReceipt, u32),
    Passed,
}

struct RootCloseSmoke {
    dockspace: NativeDockspaceApp<Panes>,
    case: Case,
    phase: Phase,
    frames_presented: u32,
}

impl RootCloseSmoke {
    fn tick(&mut self) {
        match &mut self.phase {
            Phase::Boot | Phase::Passed => {}
            Phase::AwaitPlan => {
                let plans = self.dockspace.pending_native_close_plans();
                let [plan] = plans.as_slice() else { return };
                assert!(matches!(
                    plan.target(),
                    ClosePlanTarget::Surface { surface: ROOT, .. }
                ));
                assert!(self.dockspace.pending_content_close_plans().is_empty());
                let decision = if self.case.defers() {
                    CloseDecision::Deferred
                } else {
                    CloseDecision::Veto
                };
                drop(
                    self.dockspace
                        .request_command(NativeCommand::DecideClose {
                            request: plan.request(),
                            token: plan.items()[0].token(),
                            decision,
                        })
                        .unwrap(),
                );
                self.phase = if self.case.defers() {
                    Phase::AwaitDeferred
                } else {
                    Phase::AwaitCancellation
                };
            }
            Phase::AwaitDeferred => {
                if self
                    .dockspace
                    .pending_native_close_plans()
                    .iter()
                    .any(|plan| plan.items()[0].deferred_token().is_some())
                {
                    self.phase = Phase::DeferredCommand(
                        self.dockspace
                            .request_command(NativeCommand::SelectItem { item: PANE })
                            .unwrap(),
                        self.frames_presented,
                    );
                }
            }
            Phase::DeferredCommand(receipt, frames) if self.frames_presented > *frames => {
                if !command_settled(receipt) {
                    return;
                }
                if self.case == Case::DeferredShutdown {
                    self.phase = Phase::Passed;
                    self.dockspace.request_shutdown();
                    return;
                }
                let plans = self.dockspace.pending_native_close_plans();
                let [plan] = plans.as_slice() else {
                    panic!("the deferred close is still pending")
                };
                let decision = if self.case == Case::DeferredAllow {
                    DeferredCloseDecision::Allow
                } else {
                    DeferredCloseDecision::Veto
                };
                drop(
                    self.dockspace
                        .request_command(NativeCommand::ContinueClose {
                            request: plan.request(),
                            token: plan.items()[0].deferred_token().unwrap(),
                            decision,
                        })
                        .unwrap(),
                );
                self.phase = if self.case == Case::DeferredAllow {
                    Phase::Passed
                } else {
                    Phase::AwaitCancellation
                };
            }
            Phase::AwaitCancellation
                if self.dockspace.close_progress().cancellations_committed() == 1 =>
            {
                assert!(self.dockspace.pending_native_close_plans().is_empty());
                self.phase = Phase::CancelledCommand(
                    self.dockspace
                        .request_command(NativeCommand::SelectItem { item: PANE })
                        .unwrap(),
                    self.frames_presented,
                );
            }
            Phase::CancelledCommand(receipt, frames) if self.frames_presented > *frames => {
                if !command_settled(receipt) {
                    return;
                }
                assert_eq!(self.dockspace.close_progress().requests_retained(), 1);
                assert_eq!(self.dockspace.close_progress().cancellations_committed(), 1);
                self.phase = Phase::Passed;
                self.dockspace.request_shutdown();
            }
            Phase::DeferredCommand(..) | Phase::AwaitCancellation | Phase::CancelledCommand(..) => {
            }
        }
    }
}

fn command_settled(receipt: &NativeActionReceipt) -> bool {
    match receipt.try_recv() {
        Err(TryRecvError::Empty) => false,
        Ok(Ok(NativeActionStatus::Dock(DockspaceActionStatus::Applied(_)))) => true,
        result => panic!("selection command did not settle: {result:?}"),
    }
}

impl NativeMultiviewApp for RootCloseSmoke {
    type Panes = Panes;

    fn dockspace(&self) -> &NativeDockspaceApp<Panes> {
        &self.dockspace
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut NativeFrame<'_>) {
        self.tick();
        ui.ctx().request_repaint_after(Duration::from_millis(20));
        frame.show(ui);
    }

    fn frame_finished(&mut self, report: NativeFrameReport) {
        if report.presentation != SurfacePresentationResult::Presented {
            return;
        }
        self.frames_presented += 1;
        if matches!(self.phase, Phase::Boot) {
            self.phase = match self.case {
                Case::Disabled | Case::Locked => Phase::AwaitCancellation,
                Case::AutoAllow => Phase::Passed,
                _ => Phase::AwaitPlan,
            };
            println!("root-close-ready");
        }
    }
}
