//! Repeated egui passes, native first-live settlement, and window retirement.

use std::collections::BTreeSet;
use std::error::Error;
use std::io;
use std::num::NonZeroUsize;
use std::sync::mpsc;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use dockspace::geometry::{LogicalRect, PhysicalRect};
use dockspace::model::{
    DockAnchor, DockMoveSource, DockMoveTarget, DockPlacement, DockspaceActionOutcome,
    DockspaceContainedLayout, DockspaceLayout, DockspaceNode, DockspaceRootLayout,
    DockspaceSurfaceLayout, FloatingPresentationId, ItemId, NativeWindowPlacement, RootId,
    SurfaceId, TabGroupDockMode,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    DockspaceSession,
    native::{NativeInputStorageLimit, NativeProducerStorageLimit, NativeReportStorageLimit},
};
use egui::{Context, ViewportCommand, ViewportId};
use egui_dockspace::{DockStyle, DockspaceActionStatus, PaneView, SurfacePresentationResult};
use egui_dockspace_native::{
    NativeActionReceipt, NativeActionStatus, NativeCommand, NativeDockspaceApp, NativeFrame,
    NativeFrameReport, NativeMultiviewApp, NativeOutputKey, NativeRunOptions, NativeStorageLimit,
    current_native_output, run_native_multiview,
};
use winit::{dpi::LogicalSize, window::Window};

const ROOT_SURFACE: SurfaceId = SurfaceId::new(1);
const MAIN_ROOT: RootId = RootId::new(1);
const MAIN: ItemId = ItemId::new(1);
const PAYLOAD: ItemId = ItemId::new(2);
const ROOT_OUTPUTS: usize = 256;
const PASSES: usize = 3;
const BYTE_LIMIT: usize = 4 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    Ordered,
    Combined,
    DropFirstLive,
}

impl Scenario {
    fn configured() -> Result<Self, io::Error> {
        let args: Vec<_> = std::env::args().skip(1).collect();
        let scenario = match args.as_slice() {
            [] => Self::Ordered,
            [value] if value == "ordered" => Self::Ordered,
            [value] if value == "combined" => Self::Combined,
            [value] if matches!(value.as_str(), "drop-first-live" | "late-first-live") => {
                Self::DropFirstLive
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected ordered, combined, or drop-first-live; asynchronous terminal replay is retired",
                ));
            }
        };
        Ok(scenario)
    }
}

struct ObservedRun {
    key: NativeOutputKey,
    passes: usize,
    items: BTreeSet<ItemId>,
    invalidated: bool,
}

#[derive(Default)]
struct OutputProbe {
    run: Option<ObservedRun>,
    drop_first_live: bool,
}

type Probe = Arc<Mutex<OutputProbe>>;

fn lock(probe: &Probe) -> MutexGuard<'_, OutputProbe> {
    probe.lock().unwrap_or_else(PoisonError::into_inner)
}

struct ObserveOutput(Probe);

impl egui::Plugin for ObserveOutput {
    fn debug_name(&self) -> &'static str {
        "native-output-pressure"
    }

    fn on_begin_pass(&mut self, ui: &mut egui::Ui) {
        let Some(key) = current_native_output(ui.ctx()) else {
            return;
        };
        let mut probe = lock(&self.0);
        if probe.run.as_ref().is_none_or(|run| run.key != key) {
            probe.run = Some(ObservedRun {
                key,
                passes: 0,
                items: BTreeSet::new(),
                invalidated: false,
            });
        }
        let run = probe.run.as_mut().unwrap();
        run.items.clear();
        run.passes += 1;
    }

    fn output_hook(&mut self, context: &Context, output: &mut egui::FullOutput) {
        let mut probe = lock(&self.0);
        if probe.drop_first_live
            && let Some(run) = &mut probe.run
            && Some(run.key) == current_native_output(context)
            && run.key.viewport_id() != ViewportId::ROOT
            && run.items.contains(&PAYLOAD)
            && (run.passes == PASSES || output.platform_output.request_discard_reasons.is_empty())
        {
            // Remove real pane paint before the synchronous runner validates its spans.
            run.invalidated = true;
            output.shapes.clear();
            probe.drop_first_live = false;
        }
    }
}

struct Panes(Probe);

impl PaneView for Panes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        Some(format!("Pressure pane {item}").into())
    }

    fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> egui_dockspace::PaneResponse {
        ui.label(format!("Real native output for pane {item}"));
        if ui.is_enabled()
            && let Some(run) = &mut lock(&self.0).run
            && Some(run.key) == current_native_output(ui.ctx())
        {
            run.items.insert(item);
        }
        egui_dockspace::PaneResponse::default()
    }
}

#[derive(Clone, Copy, Debug)]
struct Child {
    item: ItemId,
    surface: Option<SurfaceId>,
    output: Option<NativeOutputKey>,
}

impl Child {
    fn root(self) -> RootId {
        RootId::new(self.item.get())
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Root,
    Create(usize),
    Present(usize),
    Pressure,
    Redock(usize),
    Retire(usize),
    Reset,
    RetireBatch,
    Done,
}

struct PressureApp {
    dockspace: NativeDockspaceApp<Panes>,
    probe: Probe,
    children: Vec<Child>,
    phase: Phase,
    receipt: Option<NativeActionReceipt>,
    outcome: Option<Result<(), String>>,
    deadline: Instant,
    last_sequence: u64,
    root_outputs: usize,
    dropped_first_live: Option<NativeOutputKey>,
    require_drop: bool,
    bulk_retirement: bool,
    peak_resident: usize,
}

impl NativeMultiviewApp for PressureApp {
    type Panes = Panes;

    fn dockspace(&self) -> &NativeDockspaceApp<Panes> {
        &self.dockspace
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut NativeFrame<'_>) {
        frame.show(ui);
        let context = ui.ctx();
        if self.outcome.is_none()
            && let Err(error) = self.advance(context)
        {
            self.outcome = Some(Err(error));
        }
        if self.outcome.is_some() {
            self.phase = Phase::Done;
            context.send_viewport_cmd(ViewportCommand::Close);
        } else {
            if self.sampling_root_outputs() && context.current_pass_index() < PASSES - 1 {
                context.request_discard("output pressure repeats a real Root pass");
            }
            context.request_repaint_after(Duration::from_millis(10));
        }
    }

    fn frame_finished(&mut self, report: NativeFrameReport) {
        let run = lock(&self.probe).run.take();
        if self.outcome.is_none()
            && let Err(error) = self.observe_frame(report, run)
        {
            self.outcome = Some(Err(error));
        }
    }
}

impl PressureApp {
    fn sampling_root_outputs(&self) -> bool {
        matches!(self.phase, Phase::Pressure) && self.root_outputs < ROOT_OUTPUTS
    }

    fn observe_frame(
        &mut self,
        report: NativeFrameReport,
        run: Option<ObservedRun>,
    ) -> Result<(), String> {
        let key = report.output;
        let run = run
            .filter(|run| run.key == key)
            .ok_or("terminal lacks its exact egui run")?;
        if key.sequence() <= self.last_sequence {
            return Err(format!(
                "native output settled twice or out of order: {key:?}"
            ));
        }
        self.last_sequence = key.sequence();
        if run.invalidated {
            let child_surface = self.children[0].surface;
            let source_unchanged = self.dockspace.with_view(|view| {
                view.item(PAYLOAD).is_some_and(|item| {
                    item.surface() == ROOT_SURFACE
                        && item.root() == RootId::new(PAYLOAD.get())
                        && item.contained() == Some(FloatingPresentationId::new(1))
                }) && view
                    .contained(FloatingPresentationId::new(1))
                    .is_some_and(|source| source.rect() == source_rect())
                    && child_surface.is_none_or(|surface| view.surface(surface).is_none())
            });
            if report.presentation != SurfacePresentationResult::Dropped
                || !source_unchanged
                || child_surface.is_some_and(|surface| self.dockspace.is_surface_presented(surface))
            {
                return Err(format!(
                    "invalid first-live output changed source ownership: {report:?}"
                ));
            }
            self.dropped_first_live = Some(key);
            eprintln!("output-pressure: {key:?} dropped; source ownership remained contained");
        }
        if report.presentation != SurfacePresentationResult::Presented {
            return Ok(());
        }
        if key.viewport_id() == ViewportId::ROOT {
            if self.sampling_root_outputs() {
                if run.passes != PASSES || !run.items.contains(&MAIN) {
                    return Err(format!(
                        "{key:?} settled from {} passes without the expected Root content",
                        run.passes
                    ));
                }
                self.root_outputs += 1;
            }
            return Ok(());
        }
        for child in self
            .children
            .iter_mut()
            .filter(|child| run.items.contains(&child.item))
        {
            if let Some(previous) = child.output {
                if key.window_id() != previous.window_id()
                    || key.viewport_id() != previous.viewport_id()
                {
                    return Err(format!(
                        "pane {} acquired a different native window",
                        child.item
                    ));
                }
            } else {
                child.output = Some(key);
            }
        }
        Ok(())
    }

    fn advance(&mut self, context: &Context) -> Result<(), String> {
        if Instant::now() >= self.deadline {
            return Err(format!(
                "timed out in {:?}; outputs={}, pending={:?}",
                self.phase,
                self.root_outputs,
                self.dockspace.pending_work()
            ));
        }
        let resident = self
            .dockspace
            .input_storage_capacity_bytes()
            .map_err(|error| error.to_string())?;
        let reserved = self
            .dockspace
            .input_storage_reserved_bytes()
            .ok_or("missing input reservation")?;
        if resident > reserved || reserved > BYTE_LIMIT {
            return Err(format!(
                "input storage exceeded its bound: resident={resident}, reserved={reserved}"
            ));
        }
        self.peak_resident = self.peak_resident.max(resident);
        match self.phase {
            Phase::Root if self.dockspace.is_surface_presented(ROOT_SURFACE) => self.create(0)?,
            Phase::Create(index) => {
                if let Some(status) = egui_native_smoke::poll_action_receipt(&mut self.receipt) {
                    let child = &mut self.children[index];
                    match status? {
                        NativeActionStatus::Dock(DockspaceActionStatus::Requested {
                            outcome:
                                DockspaceActionOutcome::NativeRootTearOffRequested {
                                    root,
                                    source_surface: ROOT_SURFACE,
                                    target_surface,
                                    items,
                                    ..
                                },
                            ..
                        }) if root == child.root() && items == [child.item] => {
                            child.surface = Some(target_surface);
                            self.phase = Phase::Present(index);
                        }
                        NativeActionStatus::Dock(DockspaceActionStatus::Stale { .. }) => {
                            self.create(index)?
                        }
                        status => return Err(format!("tear-off returned {status:?}")),
                    }
                }
            }
            Phase::Present(index) if self.dockspace.is_quiescent() => {
                let child = self.children[index];
                let surface = child.surface.expect("accepted create receipt");
                if let Some(output) = child.output
                    && self.dockspace.is_surface_presented(surface)
                {
                    let hosted = self.dockspace.with_view(|view| {
                        view.item(child.item).is_some_and(|item| {
                            item.surface() == surface
                                && item.root() == child.root()
                                && item.contained().is_none()
                        })
                    });
                    if !hosted {
                        return Err(format!(
                            "presented Child {surface:?} lacked its committed ownership"
                        ));
                    }
                    if index == 0
                        && self.require_drop
                        && !self.dropped_first_live.is_some_and(|dropped| {
                            dropped.window_id() == output.window_id()
                                && dropped.viewport_id() == output.viewport_id()
                                && dropped.sequence() < output.sequence()
                        })
                    {
                        return Err(
                            "the same Child must recover from a real dropped first-live output"
                                .into(),
                        );
                    }
                    if index + 1 < self.children.len() {
                        self.create(index + 1)?;
                    } else {
                        self.verify_roster(context)?;
                        self.phase = Phase::Pressure;
                    }
                }
            }
            Phase::Pressure
                if self.root_outputs == ROOT_OUTPUTS && self.dockspace.is_quiescent() =>
            {
                self.verify_roster(context)?;
                if self.bulk_retirement {
                    let layout = DockspaceLayout::single(DockspaceNode::central_tabs(self.items()))
                        .map_err(|error| error.to_string())?;
                    self.receipt = Some(
                        self.dockspace
                            .request_layout_reset(layout)
                            .map_err(|error| error.to_string())?,
                    );
                    self.phase = Phase::Reset;
                } else {
                    self.redock(0)?;
                }
            }
            Phase::Redock(index) => {
                if let Some(status) = egui_native_smoke::poll_action_receipt(&mut self.receipt) {
                    let child = self.children[index];
                    match status? {
                        NativeActionStatus::Dock(DockspaceActionStatus::Applied(
                            DockspaceActionOutcome::RootDocked {
                                root,
                                target_root: MAIN_ROOT,
                                changed: true,
                                items,
                            },
                        )) if root == child.root() && items == [child.item] => {
                            self.phase = Phase::Retire(index)
                        }
                        NativeActionStatus::Dock(DockspaceActionStatus::Stale { .. }) => {
                            self.redock(index)?
                        }
                        status => return Err(format!("redock returned {status:?}")),
                    }
                }
            }
            Phase::Retire(index) if self.dockspace.is_quiescent() => {
                let child = self.children[index];
                let surface = child.surface.expect("previously presented Child");
                let viewport = child
                    .output
                    .expect("previously settled output")
                    .viewport_id();
                let window_gone =
                    context.input(|input| !input.raw.viewports.contains_key(&viewport));
                if window_gone && !self.dockspace.is_surface_presented(surface) {
                    if index + 1 < self.children.len() {
                        self.redock(index + 1)?;
                    } else {
                        self.verify_final_layout(context)?;
                        self.outcome = Some(Ok(()));
                    }
                }
            }
            Phase::Reset => {
                if let Some(status) = egui_native_smoke::poll_action_receipt(&mut self.receipt) {
                    match status? {
                        NativeActionStatus::LayoutReset { .. } => self.phase = Phase::RetireBatch,
                        other => return Err(format!("bulk retirement reset returned {other:?}")),
                    }
                }
            }
            Phase::RetireBatch if self.dockspace.is_quiescent() => {
                self.verify_final_layout(context)?;
                self.outcome = Some(Ok(()));
            }
            _ => {}
        }
        Ok(())
    }

    fn create(&mut self, index: usize) -> Result<(), String> {
        let slot = u32::try_from(index).expect("the fixture contains at most fifteen children");
        let placement = NativeWindowPlacement::new(
            PhysicalRect::new(
                710.0 + f64::from(slot % 4) * 85.0,
                60.0 + f64::from(slot / 4) * 90.0,
                280.0,
                200.0,
            )
            .unwrap(),
        );
        self.move_child(
            index,
            DockMoveTarget::Native {
                placement: Some(placement),
            },
        )?;
        self.phase = Phase::Create(index);
        Ok(())
    }

    fn redock(&mut self, index: usize) -> Result<(), String> {
        let previous = ItemId::new(self.children[index].item.get() - 1);
        self.move_child(
            index,
            DockMoveTarget::Dock {
                placement: DockPlacement::Center(DockAnchor::Item(previous)),
                mode: TabGroupDockMode::MergeTabs,
            },
        )?;
        self.phase = Phase::Redock(index);
        Ok(())
    }

    fn move_child(&mut self, index: usize, target: DockMoveTarget) -> Result<(), String> {
        self.receipt = Some(
            self.dockspace
                .request_command(NativeCommand::Move {
                    source: DockMoveSource::Root(self.children[index].root()),
                    target,
                })
                .map_err(|error| error.to_string())?,
        );
        Ok(())
    }

    fn verify_roster(&self, context: &Context) -> Result<(), String> {
        let root = current_native_output(context)
            .filter(|output| output.viewport_id() == ViewportId::ROOT)
            .ok_or("native roster check has no Root output identity")?;
        let mut windows = BTreeSet::from([u64::from(root.window_id())]);
        let mut viewports = BTreeSet::from([ViewportId::ROOT]);
        for child in &self.children {
            let output = child
                .output
                .ok_or("Child missing its real presented output")?;
            if !windows.insert(u64::from(output.window_id()))
                || !viewports.insert(output.viewport_id())
            {
                return Err("multiple children shared an output identity".into());
            }
        }
        let roster =
            context.input(|input| input.raw.viewports.keys().copied().collect::<BTreeSet<_>>());
        if roster != viewports {
            return Err(format!(
                "expected native roster {viewports:?}, observed {roster:?}"
            ));
        }
        Ok(())
    }

    fn verify_final_layout(&self, context: &Context) -> Result<(), String> {
        let exact = self.dockspace.with_view(|view| {
            view.surfaces().count() == 1
                && view
                    .surface(ROOT_SURFACE)
                    .is_some_and(|surface| surface.contained_count() == 0)
                && view.item(MAIN).is_some_and(|item| {
                    item.root() == MAIN_ROOT
                        && item
                            .tabs()
                            .is_some_and(|tabs| tabs.items().eq(self.items()))
                })
        });
        if !exact || !context.input(|input| input.raw.viewports.len() == 1) {
            return Err(
                "final Root did not retain every pane in order after native retirement".into(),
            );
        }
        Ok(())
    }

    fn items(&self) -> impl Iterator<Item = ItemId> + '_ {
        std::iter::once(MAIN).chain(self.children.iter().map(|child| child.item))
    }
}

fn source_rect() -> LogicalRect {
    LogicalRect::new(60.0, 70.0, 360.0, 240.0).expect("valid contained source rectangle")
}

fn exercise() -> Result<(), Box<dyn Error>> {
    let scenario = Scenario::configured()?;
    let last = if scenario == Scenario::Combined {
        16
    } else {
        2
    };
    let children: Vec<_> = (2..=last)
        .map(|id| Child {
            item: ItemId::new(id),
            surface: None,
            output: None,
        })
        .collect();
    let mut surface = DockspaceSurfaceLayout::new(
        ROOT_SURFACE,
        DockspaceRootLayout::new(MAIN_ROOT, DockspaceNode::central_tabs([MAIN])),
    );
    for child in &children {
        surface = surface.with_contained(DockspaceContainedLayout::new(
            FloatingPresentationId::new(child.item.get() - 1),
            DockspaceRootLayout::new(child.root(), DockspaceNode::central_tabs([child.item])),
            source_rect(),
        ));
    }
    let mut policy = DockPolicy::default();
    policy.set_allow_native_surfaces(true);
    let style = DockStyle::default();
    let session = DockspaceSession::from_layout_with_presentation_config(
        DockspaceLayout::new([surface])?,
        policy,
        style.presentation_config()?,
    )?;
    let slots = |count| NonZeroUsize::new(count).unwrap();
    let bulk_retirement = scenario == Scenario::Combined;
    let input =
        NativeInputStorageLimit::new(slots(if bulk_retirement { 2 } else { 512 }), 768 * 1024)
            .with_producer_storage_limit(NativeProducerStorageLimit::new(
                slots(32),
                slots(8),
                128 * 1024,
            ))
            .with_report_storage_limit(NativeReportStorageLimit::new(
                slots(64),
                slots(16),
                256 * 1024,
            ));
    let storage = NativeStorageLimit::new(input, BYTE_LIMIT, 48, 16)?;
    let require_drop = scenario == Scenario::DropFirstLive;
    let probe = Arc::new(Mutex::new(OutputProbe {
        drop_first_live: require_drop,
        ..Default::default()
    }));
    let context = Context::default();
    context.options_mut(|options| options.max_passes = NonZeroUsize::new(PASSES).unwrap());
    context.add_plugin(ObserveOutput(Arc::clone(&probe)));
    let dockspace = NativeDockspaceApp::new_with_storage_limit(
        egui::Id::unique("native-output-pressure"),
        session,
        ROOT_SURFACE,
        Panes(Arc::clone(&probe)),
        style,
        Default::default(),
        storage,
    )?;
    let mut app = PressureApp {
        dockspace,
        probe,
        children,
        phase: Phase::Root,
        receipt: None,
        outcome: None,
        deadline: Instant::now() + Duration::from_secs(120),
        last_sequence: 0,
        root_outputs: 0,
        dropped_first_live: None,
        require_drop,
        bulk_retirement,
        peak_resident: 0,
    };
    run_native_multiview(
        NativeRunOptions {
            window: Window::default_attributes()
                .with_title("Dockspace real output pressure")
                .with_inner_size(LogicalSize::new(640.0, 480.0)),
            ..Default::default()
        },
        context,
        &mut app,
    )
    .map_err(|error| {
        io::Error::other(format!(
            "output-pressure: {scenario:?} in {:?} after {} sampled outputs: {error:?}",
            app.phase, app.root_outputs,
        ))
    })?;
    app.outcome
        .take()
        .unwrap_or_else(|| Err(format!("window exited in {:?}", app.phase)))
        .map_err(io::Error::other)?;
    if !app.dockspace.is_shutdown_drained() || app.root_outputs != ROOT_OUTPUTS {
        return Err("native output pressure did not finish settlement and cleanup".into());
    }
    println!(
        "output-pressure: {scenario:?} PASS; {} repeated Root outputs, {} retired children, input peak={} bytes",
        app.root_outputs,
        app.children.len(),
        app.peak_resident
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let (finished, completion) = mpsc::channel();
    let watchdog = std::thread::spawn(move || {
        if matches!(
            completion.recv_timeout(Duration::from_secs(130)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            eprintln!("output-pressure: process watchdog expired");
            std::process::exit(1);
        }
    });
    let result = exercise();
    let _ = finished.send(());
    watchdog.join().expect("the process watchdog must join");
    result
}
