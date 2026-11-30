use crate::{NativeActionRequestError, NativeCommand, NativeDockspaceApp};
use dockspace::{
    model::{DockspaceLayout, DockspaceNode, ItemId, SurfaceId},
    policy::DockPolicy,
    runtime::{DockspaceSession, native::NativeReceiverAnswer},
};
use egui_dockspace::{DockStyle, PaneView};

const FIRST: ItemId = ItemId::new(1);

struct Panes;

impl PaneView for Panes {
    fn title(&self, _: ItemId) -> Option<egui::WidgetText> {
        None
    }

    fn ui(&mut self, _: ItemId, _: &mut egui::Ui) -> egui_dockspace::PaneResponse {
        egui_dockspace::PaneResponse::default()
    }
}

fn app() -> NativeDockspaceApp<Panes> {
    let style = DockStyle::default();
    let session = DockspaceSession::from_layout_with_presentation_config(
        DockspaceLayout::single(DockspaceNode::central_tabs([FIRST, ItemId::new(2)])).unwrap(),
        DockPolicy::default(),
        style.presentation_config().unwrap(),
    )
    .unwrap();
    NativeDockspaceApp::new(
        egui::Id::unique("native-command-service"),
        session,
        SurfaceId::new(1),
        Panes,
        style,
    )
    .unwrap()
}

fn service_command(app: &NativeDockspaceApp<Panes>) {
    let state = &mut *app.state.borrow_mut();
    let published = state.session.version();
    let mut frame = state
        .session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap();
    let submitted = state
        .application_actions
        .submit_queued(&mut frame, published)
        .unwrap();
    assert!(submitted.is_some());
    let report = frame.commit().unwrap();
    state.settle_action(submitted, &report).unwrap();
}

#[test]
fn service_completes_independent_receipts_without_root_paint_or_result_reads() {
    use crate::NativeActionStatus;

    let app = app();
    let context = egui::Context::default();
    let pass = context.cumulative_pass_nr_for(egui::ViewportId::ROOT);
    let first = app
        .request_command(NativeCommand::SetArrangementLocked { locked: true })
        .unwrap();
    service_command(&app);
    assert!(app.arrangement_locked());
    let second = app
        .request_command(NativeCommand::SetArrangementLocked { locked: false })
        .unwrap();
    service_command(&app);
    assert!(!app.arrangement_locked());
    assert!(matches!(
        second.try_recv(),
        Ok(Ok(NativeActionStatus::ArrangementLockChanged {
            locked: false,
            changed: true,
            ..
        }))
    ));
    assert!(matches!(
        first.try_recv(),
        Ok(Ok(NativeActionStatus::ArrangementLockChanged {
            locked: true,
            changed: true,
            ..
        }))
    ));
    assert_eq!(
        first.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    );
    assert_eq!(
        second.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    );
    assert_eq!(context.cumulative_pass_nr_for(egui::ViewportId::ROOT), pass);
}

#[test]
fn dropping_a_receipt_does_not_cancel_the_accepted_request() {
    let app = app();
    drop(
        app.request_command(NativeCommand::SetArrangementLocked { locked: true })
            .unwrap(),
    );
    let error = app
        .request_command(NativeCommand::SelectItem { item: FIRST })
        .unwrap_err();
    assert_eq!(error.reason(), NativeActionRequestError::Busy);
    service_command(&app);
    assert!(app.arrangement_locked());
    drop(
        app.request_command(NativeCommand::SelectItem { item: FIRST })
            .unwrap(),
    );
}
