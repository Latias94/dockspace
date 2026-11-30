//! Real-window fatal teardown followed by a fresh native application.
//!
//! Input consists of public application commands. This does not qualify physical
//! mouse delivery, cross-monitor DPI transitions or OS close-button requests.

mod journey;

use std::collections::BTreeMap;
use std::error::Error;
use std::io;
use std::sync::mpsc;
use std::time::Duration;

use dockspace::model::{
    DockAnchor, DockPlacement, DockspaceLayout, DockspaceNode, DockspaceRootLayout,
    DockspaceSurfaceLayout, ItemId, PreparedTabsGroup, RootId, SurfaceId,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{DockspaceSession, paint::SurfaceUnavailableReason};
use egui_dockspace::{DockStyle, PaneView};
use egui_dockspace_native::{
    NativeDockspaceApp, NativeEvent, NativeRunOptions, run_native_multiview_on,
};
use winit::{dpi::LogicalSize, event_loop::EventLoop, window::Window};

const ROOT: SurfaceId = SurfaceId::new(1);
const ITEMS: [ItemId; 4] = [
    ItemId::new(1),
    ItemId::new(2),
    ItemId::new(3),
    ItemId::new(4),
];

struct Panes(BTreeMap<ItemId, String>);

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        self.0
            .contains_key(&item)
            .then(|| format!("Recovery {item}").into())
    }

    fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> egui_dockspace::PaneResponse {
        ui.text_edit_multiline(self.0.get_mut(&item).unwrap());
        egui_dockspace::PaneResponse::default()
    }
}

type App = NativeDockspaceApp<Panes>;

fn policy() -> DockPolicy {
    let mut policy = DockPolicy::default();
    policy.set_allow_native_surfaces(true);
    policy
}

fn app(layout: DockspaceLayout, panes: Panes) -> Result<App, Box<dyn Error>> {
    let style = DockStyle::default();
    Ok(NativeDockspaceApp::new(
        egui::Id::unique("native-recovery"),
        DockspaceSession::from_layout_with_presentation_config(
            layout,
            policy(),
            style.presentation_config()?,
        )?,
        ROOT,
        panes,
        style,
    )?)
}

fn run(
    event_loop: &mut EventLoop<NativeEvent>,
    journey: &mut journey::Journey,
) -> Result<(), egui_dockspace_native::NativeRuntimeError> {
    let options = NativeRunOptions {
        window: Window::default_attributes()
            .with_title("Dockspace recovery qualification")
            .with_inner_size(LogicalSize::new(720.0, 520.0)),
        ..Default::default()
    };
    run_native_multiview_on(event_loop, options, egui::Context::default(), journey)
}

fn exercise() -> Result<(), Box<dyn Error>> {
    let expected: BTreeMap<_, _> = ITEMS
        .into_iter()
        .map(|item| (item, format!("edited document {item}")))
        .collect();
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        ROOT,
        DockspaceRootLayout::new(RootId::new(1), DockspaceNode::tabs(ITEMS)),
    )])?;
    let app = app(layout, Panes(expected.clone()))?;
    let stale = app.capture_tabs_group(DockAnchor::Item(ITEMS[0]))?;
    let mut old = journey::Journey::new(app, true, None);
    let mut event_loop = EventLoop::with_user_event().build()?;
    let failed = run(&mut event_loop, &mut old);
    if let Some(Err(error)) = old.outcome.take() {
        return Err(io::Error::other(error).into());
    }
    let error = failed.expect_err("the invalid Root roster must end the first run");
    let cause = format!("{error:?}");
    assert!(
        old.injected_invalid_roster(),
        "earlier native failure: {cause}"
    );
    assert!(
        cause.contains("WindowPlacementUnavailable"),
        "unexpected invalid roster diagnostic: {cause}"
    );
    old.app.with_errors(|primary, cleanup| {
        assert_eq!(format!("{:?}", primary.unwrap()), cause);
        assert!(cleanup.is_empty(), "fatal cleanup failed: {cleanup:?}");
    });
    assert!(
        old.app.is_shutdown_drained(),
        "shutdown is not drained: {:?}",
        old.app.pending_work()
    );
    let checkpoint = old.app.with_view(|view| view.to_layout());
    let documents = old.app.with_panes(|panes| panes.0.clone());
    assert_eq!(documents, expected);
    eprintln!("recovery-smoke: invalid roster rejected and native cleanup drained");

    // This application's explicit recovery policy brings orphaned logical
    // surfaces into the Root. Native hosting is re-established by new commands;
    // a logical checkpoint does not carry old OS-window ownership.
    let style = DockStyle::default();
    let mut session = DockspaceSession::from_layout_with_presentation_config(
        checkpoint,
        policy(),
        style.presentation_config()?,
    )?;
    let mut frame = session.begin_host_frame()?;
    for item in ITEMS {
        if frame.view().item(item).unwrap().surface() != ROOT {
            frame.dock_item_current(item, DockPlacement::After(ITEMS[0]))?;
        }
    }
    frame.complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)?;
    frame.commit()?;
    let recovered = NativeDockspaceApp::new(
        egui::Id::unique("recovered-native-app"),
        session,
        ROOT,
        Panes(documents),
        style,
    )?;
    let mut recovered = journey::Journey::new(recovered, false, Some(stale));
    run(&mut event_loop, &mut recovered)?;
    recovered
        .outcome
        .take()
        .unwrap_or_else(|| Err("the new native host exited before the journey completed".into()))
        .map_err(io::Error::other)?;
    let recovered = recovered.app;
    assert!(
        recovered.is_shutdown_drained(),
        "fresh host did not drain on exit"
    );
    recovered.with_errors(|primary, cleanup| {
        assert!(
            primary.is_none() && cleanup.is_empty(),
            "new runtime failed: {primary:?}, {cleanup:?}"
        )
    });
    recovered.with_panes(|panes| assert_eq!(panes.0, expected));
    recovered.with_view(|view| {
        for item in ITEMS {
            assert_eq!(view.item(item).unwrap().surface(), ROOT);
        }
        let mut items = view
            .item(ITEMS[0])
            .unwrap()
            .tabs()
            .expect("item is an inline tab")
            .items()
            .collect::<Vec<_>>();
        items.sort_unstable();
        assert_eq!(items, ITEMS);
    });
    old.app.with_errors(|primary, cleanup| {
        assert_eq!(format!("{:?}", primary.unwrap()), cause);
        assert!(cleanup.is_empty());
    });
    println!(
        "recovery-smoke: PASS; two real native hosts; fatal cleanup, fresh windows, stale authority rejection and retained documents"
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let (finished, completion) = mpsc::channel();
    let watchdog = std::thread::spawn(move || {
        if matches!(
            completion.recv_timeout(Duration::from_secs(60)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            eprintln!("recovery-smoke: process watchdog expired");
            std::process::exit(1);
        }
    });
    let result = exercise();
    let _ = finished.send(());
    watchdog.join().expect("the process watchdog must join");
    result
}
