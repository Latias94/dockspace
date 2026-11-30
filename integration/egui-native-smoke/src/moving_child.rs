//! Presented product observations for two physical managed-child drags on AppKit and X11.

use std::io::BufRead as _;
use std::sync::{Arc, Mutex, mpsc};

use dockspace::model::DockspaceView;
use egui::{Rect, accesskit::Role};
use egui_dockspace::SurfacePresentationResult;
use egui_dockspace_native::{
    NativeActionReceipt, NativeFrameReport, NativeOutputKey, current_native_output,
};
use egui_native_smoke::accessibility::AccessibilityTree;
use winit::dpi::LogicalPosition;
#[cfg(target_os = "linux")]
use winit::platform::x11::EventLoopBuilderExtX11 as _;

use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Case {
    Redock,
    Escape,
}

impl Case {
    pub(super) fn from_args() -> Option<Self> {
        match env::args().nth(1).as_deref() {
            Some("--live-moving-child-redock") => Some(Self::Redock),
            Some("--live-moving-child-escape") => Some(Self::Escape),
            _ => None,
        }
    }
}

pub(super) fn run(case: Case) -> Result<(), Box<dyn Error>> {
    let main = DockspaceRootLayout::new(MAIN_ROOT, DockspaceNode::central_tabs([MAIN_ITEM]));
    let child = DockspaceContainedLayout::new(
        CHILD_FLOATING,
        DockspaceRootLayout::new(CHILD_ROOT, DockspaceNode::tabs([CHILD_ITEM])),
        LogicalRect::new(80.0, 65.0, 280.0, 220.0)?,
    );
    let layout = DockspaceLayout::new([
        DockspaceSurfaceLayout::new(ROOT_SURFACE, main).with_contained(child)
    ])?;
    let mut policy = DockPolicy::default();
    policy.set_allow_native_surfaces(true);
    let style = DockStyle::default();
    let session = DockspaceSession::from_layout_with_presentation_config(
        layout,
        policy,
        style.presentation_config()?,
    )?;
    let dockspace = NativeDockspaceApp::new(
        egui::Id::unique("native-moving-child-smoke"),
        session,
        ROOT_SURFACE,
        SmokePanes::new(),
        style,
    )?;
    let context = egui::Context::default();
    context.data_mut(|data| {
        data.insert_temp(
            egui::Id::unique("egui-dockspace-native-drag-preview-diagnostic"),
            true,
        );
    });
    let observations = Arc::new(Mutex::new(Observations::default()));
    context.add_plugin(Probe {
        observations: Arc::clone(&observations),
        trees: BTreeMap::new(),
    });
    let (send, external) = mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let mut line = String::new();
        let accepted = io::stdin().lock().read_line(&mut line).is_ok()
            && line.trim_end() == "editor-live-observed";
        let _ = send.send(accepted);
    });
    let mut smoke = MovingChildSmoke {
        dockspace,
        case,
        deadline: Instant::now() + Duration::from_secs(45),
        phase: Phase::Setup,
        observations,
        external,
        root: None,
        child: None,
        receipt: None,
        child_surface: None,
        guide_sent: false,
        preview_sent: false,
        outcome: None,
    };
    let options = NativeRunOptions {
        window: Window::default_attributes()
            .with_title("Dockspace moving child smoke")
            .with_inner_size(LogicalSize::new(525.0, 380.0))
            .with_position(LogicalPosition::new(64.0, 78.0)),
        #[cfg(target_os = "linux")]
        configure_event_loop: Some(Box::new(|builder| {
            builder.with_x11();
        })),
        ..Default::default()
    };
    run_native_multiview(options, context, &mut smoke)?;
    smoke
        .outcome
        .unwrap_or_else(|| Err("moving-child smoke exited early".into()))
        .map_err(io::Error::other)?;
    if !smoke.dockspace.is_shutdown_drained() {
        return Err(io::Error::other("moving-child smoke did not drain native shutdown").into());
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
struct WindowOutput {
    key: NativeOutputKey,
    inner: Rect,
    native_scale: f32,
    child_tab: Option<(f64, f64)>,
    center_guide: Option<(f64, f64)>,
    dock_preview: bool,
}

impl WindowOutput {
    fn client_descriptor(self) -> String {
        format!(
            "{} {} {} {} {} {}",
            u64::from(self.key.window_id()),
            self.native_scale,
            self.inner.min.x,
            self.inner.min.y,
            self.inner.max.x,
            self.inner.max.y
        )
    }
}

#[derive(Default)]
struct Observations {
    staged: Option<WindowOutput>,
    escape: bool,
    released_after_escape: bool,
}

struct Probe {
    observations: Arc<Mutex<Observations>>,
    trees: BTreeMap<ViewportId, AccessibilityTree>,
}

impl egui::plugin::Plugin for Probe {
    fn debug_name(&self) -> &'static str {
        "moving-child-smoke"
    }

    fn input_hook(&mut self, context: &egui::Context, input: &mut egui::RawInput) {
        context.enable_accesskit();
        if current_native_output(context).is_none() {
            return;
        }
        let mut observations = self.observations.lock().unwrap();
        observations.staged = None;
        for event in &input.events {
            match event {
                egui::Event::Key {
                    key: egui::Key::Escape,
                    pressed: true,
                    repeat: false,
                    ..
                } => {
                    observations.escape = true;
                }
                egui::Event::PointerButton {
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    ..
                } if observations.escape => {
                    observations.released_after_escape = true;
                }
                _ => {}
            }
        }
    }

    fn output_hook(&mut self, context: &egui::Context, output: &mut egui::FullOutput) {
        let (Some(key), Some(update)) = (
            current_native_output(context),
            output.platform_output.accesskit_update.as_ref(),
        ) else {
            return;
        };
        // Keep the tree's delta stream current even when a frame is dropped.
        let tree = self.trees.entry(key.viewport_id()).or_default();
        tree.apply(update)
            .expect("the smoke observes a complete accessibility delta");
        let Some((inner, native_scale)) = context.input(|input| {
            let viewport = input.raw.viewports.get(&key.viewport_id())?;
            Some((viewport.inner_rect?, viewport.native_pixels_per_point?))
        }) else {
            return;
        };
        let scale = f64::from(output.pixels_per_point);
        let point = |role, label, horizontal_fraction| {
            let (id, _) = tree
                .nodes()
                .find(|(_, node)| node.role() == role && node.label() == Some(label))?;
            let bounds = tree.bounds(*id)?;
            Some((
                f64::from(inner.min.x)
                    + (bounds.x0 + (bounds.x1 - bounds.x0) * horizontal_fraction) / scale,
                f64::from(inner.min.y) + f64::midpoint(bounds.y0, bounds.y1) / scale,
            ))
        };
        self.observations.lock().unwrap().staged = Some(WindowOutput {
            key,
            inner,
            native_scale,
            child_tab: point(Role::Tab, "Child", 0.35),
            center_guide: point(Role::Label, "Dockspace center drop guide", 0.5),
            dock_preview: tree
                .nodes()
                .any(|(_, node)| node.label() == Some("Dockspace dock preview emitted")),
        });
    }
}

#[derive(Clone, Copy, Debug)]
enum Phase {
    Setup,
    AwaitFirstLive,
    Drag { original: NativeOutputKey },
    AwaitExternal,
    Done,
}

struct MovingChildSmoke {
    dockspace: NativeDockspaceApp<SmokePanes>,
    case: Case,
    deadline: Instant,
    phase: Phase,
    observations: Arc<Mutex<Observations>>,
    external: mpsc::Receiver<bool>,
    root: Option<WindowOutput>,
    child: Option<WindowOutput>,
    receipt: Option<NativeActionReceipt>,
    child_surface: Option<SurfaceId>,
    guide_sent: bool,
    preview_sent: bool,
    outcome: Option<Result<(), String>>,
}

impl NativeMultiviewApp for MovingChildSmoke {
    type Panes = SmokePanes;

    fn dockspace(&self) -> &NativeDockspaceApp<Self::Panes> {
        &self.dockspace
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut NativeFrame<'_>) {
        frame.show(ui);
        ui.ctx().request_repaint_after(Duration::from_millis(16));
    }

    fn frame_finished(&mut self, report: NativeFrameReport) {
        let (sample, released_after_escape) = {
            let mut observations = self.observations.lock().unwrap();
            (
                observations.staged.take(),
                observations.released_after_escape,
            )
        };
        if report.presentation == SurfacePresentationResult::Presented
            && let Some(sample) = sample.filter(|sample| sample.key == report.output)
        {
            if report.output.viewport_id() == ViewportId::ROOT {
                self.root = Some(sample);
            } else {
                self.child = Some(sample);
            }
        }
        match self.advance(released_after_escape) {
            Ok(false) => return,
            Ok(true) => self.outcome = Some(Ok(())),
            Err(error) => self.outcome = Some(Err(error)),
        }
        self.phase = Phase::Done;
        self.dockspace.request_shutdown();
    }
}

impl MovingChildSmoke {
    fn advance(&mut self, released_after_escape: bool) -> Result<bool, String> {
        if matches!(self.phase, Phase::Done) {
            return Ok(false);
        }
        if Instant::now() >= self.deadline {
            return Err(format!(
                "moving-child {:?} timed out in {:?}; pending={:?}",
                self.case,
                self.phase,
                self.dockspace.pending_work()
            ));
        }
        let Some(root) = self.root else {
            return Ok(false);
        };
        let root_presented = self.dockspace.is_surface_presented(ROOT_SURFACE);
        let settled = root_presented && self.dockspace.is_quiescent();
        match self.phase {
            Phase::Setup if settled => {
                // The only docking command arranges the initial single-pane managed Child.
                let scale = f64::from(root.native_scale);
                let bounds = PhysicalRect::new(
                    (f64::from(root.inner.max.x) + 64.0) * scale,
                    (f64::from(root.inner.min.y) + 48.0) * scale,
                    300.0 * scale,
                    230.0 * scale,
                )
                .map_err(|error| format!("invalid Child setup placement: {error:?}"))?;
                self.receipt = Some(
                    self.dockspace
                        .request_command(NativeCommand::Move {
                            source: DockMoveSource::Root(CHILD_ROOT),
                            target: DockMoveTarget::Native {
                                placement: Some(NativeWindowPlacement::new(bounds)),
                            },
                        })
                        .map_err(action_request_message)?,
                );
                self.phase = Phase::AwaitFirstLive;
            }
            Phase::AwaitFirstLive => {
                if let Some(status) = egui_native_smoke::poll_action_receipt(&mut self.receipt) {
                    self.child_surface = match status? {
                        NativeActionStatus::Dock(DockspaceActionStatus::Requested {
                            outcome:
                                DockspaceActionOutcome::NativeRootTearOffRequested {
                                    root: CHILD_ROOT,
                                    source_surface: ROOT_SURFACE,
                                    target_surface,
                                    items,
                                },
                            ..
                        }) if items == [CHILD_ITEM] => Some(target_surface),
                        status => {
                            return Err(format!("unexpected Child setup outcome: {status:?}"));
                        }
                    };
                }
                if let (Some(surface), Some(child)) = (self.child_surface, self.child)
                    && settled
                    && self.dockspace.is_surface_presented(surface)
                    && let Some((x, y)) = child.child_tab
                {
                    if !self.original_layout(surface) {
                        return Err("the setup did not present the exact single-pane Child".into());
                    }
                    eprintln!(
                        "editor-live-ready: {} {} {x} {y}",
                        root.client_descriptor(),
                        child.client_descriptor()
                    );
                    self.phase = Phase::Drag {
                        original: child.key,
                    };
                }
            }
            Phase::Drag { original } => {
                let surface = self.child_surface.expect("first-live Child surface");
                if self.case == Case::Redock {
                    if !self.guide_sent
                        && root_presented
                        && let Some((x, y)) = root.center_guide
                    {
                        eprintln!(
                            "editor-live-guide: {} {x} {y} {} {}",
                            u64::from(root.key.window_id()),
                            root.inner.min.x,
                            root.inner.min.y,
                        );
                        self.guide_sent = true;
                    }
                    if self.guide_sent && !self.preview_sent && root_presented && root.dock_preview
                    {
                        eprintln!("editor-live-preview: Root dock preview presented");
                        self.preview_sent = true;
                    }
                    if settled
                        && self.preview_sent
                        && root.child_tab.is_some()
                        && !self.dockspace.is_surface_presented(surface)
                        && self.dockspace.with_view(|view| {
                            view.surfaces().count() == 1
                                && view.surface(surface).is_none()
                                && has_tabs(
                                    view,
                                    ROOT_SURFACE,
                                    MAIN_ROOT,
                                    &[MAIN_ITEM, CHILD_ITEM],
                                    CHILD_ITEM,
                                )
                        })
                    {
                        self.complete();
                    }
                } else if settled
                    && released_after_escape
                    && self.dockspace.is_surface_presented(surface)
                    && self.child.is_some_and(|child| {
                        child.key.window_id() == original.window_id()
                            && child.key.viewport_id() == original.viewport_id()
                    })
                {
                    // The driver checks exact OS geometry against a pre-press
                    // sample taken after the first presented frame.
                    if !self.original_layout(surface) {
                        return Err("Escape or the late release changed the original layout".into());
                    }
                    self.complete();
                }
            }
            Phase::AwaitExternal => match self.external.try_recv() {
                Ok(true) => return Ok(true),
                Err(mpsc::TryRecvError::Empty) => {}
                _ => {
                    return Err("the independent OS observer did not acknowledge completion".into());
                }
            },
            Phase::Setup | Phase::Done => {}
        }
        Ok(false)
    }

    fn original_layout(&self, surface: SurfaceId) -> bool {
        self.dockspace.with_view(|view| {
            view.surfaces().count() == 2
                && view.contained(CHILD_FLOATING).is_none()
                && has_tabs(view, ROOT_SURFACE, MAIN_ROOT, &[MAIN_ITEM], MAIN_ITEM)
                && has_tabs(view, surface, CHILD_ROOT, &[CHILD_ITEM], CHILD_ITEM)
                && view
                    .root(CHILD_ROOT)
                    .is_some_and(|root| !root.retains_empty_central_root())
        })
    }

    fn complete(&mut self) {
        eprintln!(
            "editor-live-complete: {:?} layout presented and native work settled",
            self.case
        );
        self.phase = Phase::AwaitExternal;
    }
}

fn has_tabs(
    view: DockspaceView<'_>,
    surface: SurfaceId,
    root: RootId,
    items: &[ItemId],
    selected: ItemId,
) -> bool {
    view.surface(surface).is_some_and(|surface| {
        surface.contained_count() == 0
            && surface
                .main_root()
                .filter(|main| main.id() == root)
                .and_then(|main| main.content())
                .and_then(|content| content.tabs())
                .is_some_and(|tabs| {
                    tabs.items().eq(items.iter().copied())
                        && tabs.visible_selected() == Some(selected.into())
                })
    })
}
