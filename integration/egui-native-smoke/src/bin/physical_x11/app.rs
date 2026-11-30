//! Observes real winit/WGPU frames while the XTest thread drives the journey.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use dockspace::model::{
    DockspaceAxis, DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout,
    DockspaceView, ItemId, RootId, SurfaceId,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::DockspaceSession;
use egui::{Context, FullOutput, ViewportCommand, ViewportId, accesskit::TreeUpdate};
use egui_dockspace::{DockStyle, PaneView, SurfacePresentationResult};
use egui_dockspace_native::{
    NativeDockspaceApp, NativeFrame, NativeFrameReport, NativeMultiviewApp, NativeOutputKey,
    NativeRunOptions, current_native_output, run_native_multiview,
};
use egui_native_smoke::accessibility::AccessibilityTree;
use winit::dpi::{LogicalPosition, LogicalSize};
use winit::platform::x11::EventLoopBuilderExtX11 as _;
use winit::window::Window;

use super::assertions::{
    NestedPaneCase, POINTER_DIAGNOSTIC_LABEL, PaneEdgeCase, ROOT_PANE_CONTENT_LABEL,
};
use super::driver::{self, Mode, RedockTarget};

#[path = "nested.rs"]
mod nested;

pub(super) const ROOT_SURFACE: SurfaceId = SurfaceId::new(1);
const MAIN_ROOT: RootId = RootId::new(1);
const MAIN_ITEM: ItemId = ItemId::new(1);
pub(super) const CHILD_ITEM: ItemId = ItemId::new(2);
const ANCHOR_ITEM: ItemId = ItemId::new(4);
pub(super) const ROOT_WINDOW_TITLE: &str = "egui_dockspace physical X11 smoke";
pub(super) const ROOT_TARGET_LABEL: &str = "Root docking target";
pub(super) const CHILD_TAB_LABEL: &str = "Child";
pub(super) const CHILD_CLOSE_LABEL: &str = "Close Child";
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ProductPhase {
    #[default]
    AwaitingRoot,
    RootPresented,
    ChildFirstLive,
    Redocked,
    Retired,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ProductObservation {
    pub(super) phase: ProductPhase,
    pub(super) quiescent: bool,
    pub(super) redock_layout: Option<RedockLayout>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RedockLayout {
    Center,
    TabBefore,
    OverflowBefore,
    StationaryCenter,
    Edge(PaneEdgeCase),
    Nested(NestedPaneCase),
}

fn observed_redock_layout(view: DockspaceView<'_>) -> Option<RedockLayout> {
    let main = view.item(MAIN_ITEM)?;
    let child = view.item(CHILD_ITEM)?;
    if [main, child].iter().any(|item| {
        item.surface() != ROOT_SURFACE || item.root() != MAIN_ROOT || item.contained().is_some()
    }) {
        return None;
    }
    let content = view.surface(ROOT_SURFACE)?.main_root()?.content()?;
    if let Some(tabs) = content.tabs() {
        return match tabs.items().collect::<Vec<_>>().as_slice() {
            [MAIN_ITEM, CHILD_ITEM] => Some(RedockLayout::Center),
            [CHILD_ITEM, MAIN_ITEM] => Some(RedockLayout::TabBefore),
            _ => None,
        };
    }
    let split = content.split()?;
    if split.child_count() != 2
        || split
            .weights()
            .any(|weight| (weight - 0.5).abs() > f64::EPSILON)
    {
        return None;
    }
    let mut children = split.children();
    let first = children.next()?.tabs()?.items().collect::<Vec<_>>();
    let second = children.next()?.tabs()?.items().collect::<Vec<_>>();
    let child_before = match (first.as_slice(), second.as_slice()) {
        ([CHILD_ITEM], [MAIN_ITEM]) => true,
        ([MAIN_ITEM], [CHILD_ITEM]) => false,
        _ => return None,
    };
    let edge = match (split.axis(), child_before) {
        (DockspaceAxis::Horizontal, true) => PaneEdgeCase::West,
        (DockspaceAxis::Horizontal, false) => PaneEdgeCase::East,
        (DockspaceAxis::Vertical, true) => PaneEdgeCase::North,
        (DockspaceAxis::Vertical, false) => PaneEdgeCase::South,
    };
    Some(RedockLayout::Edge(edge))
}

fn observed_anchor_redock_layout(view: DockspaceView<'_>) -> Option<RedockLayout> {
    let root = view.surface(ROOT_SURFACE)?.main_root()?;
    let tabs = root.content()?.tabs()?;
    if !(view.surfaces().count() == 1
        && view.surface(ROOT_SURFACE)?.contained_count() == 0
        && root.id() == MAIN_ROOT
        && tabs.is_central()
        && tabs.selected().and_then(|tab| tab.item()) == Some(CHILD_ITEM)
        && [ANCHOR_ITEM, CHILD_ITEM, MAIN_ITEM].iter().all(|item| {
            view.item(*item)
                .is_some_and(|item| item.root() == MAIN_ROOT && item.contained().is_none())
        }))
    {
        return None;
    }
    match tabs.items().collect::<Vec<_>>().as_slice() {
        [ANCHOR_ITEM, CHILD_ITEM, MAIN_ITEM] => Some(RedockLayout::OverflowBefore),
        [ANCHOR_ITEM, MAIN_ITEM, CHILD_ITEM] => Some(RedockLayout::StationaryCenter),
        _ => None,
    }
}

pub(super) type Shared = Arc<(Mutex<SharedState>, Condvar)>;

#[derive(Clone)]
pub(super) struct ViewportSnapshot {
    pub(super) key: NativeOutputKey,
    pub(super) pixels_per_point: f32,
    pub(super) tree: TreeUpdate,
}

#[derive(Default)]
pub(super) struct SharedState {
    pub(super) observation: ProductObservation,
    pub(super) error: Option<String>,
    pub(super) driver_result: Option<Result<(), String>>,
    staged: Option<ViewportSnapshot>,
    pub(super) presented: BTreeMap<ViewportId, ViewportSnapshot>,
}

struct SemanticOutput {
    shared: Shared,
    trees: BTreeMap<ViewportId, AccessibilityTree>,
}

impl egui::Plugin for SemanticOutput {
    fn debug_name(&self) -> &'static str {
        "physical-smoke-semantic-output"
    }

    fn input_hook(&mut self, context: &Context, _input: &mut egui::RawInput) {
        context.enable_accesskit();
    }

    fn on_begin_pass(&mut self, _ui: &mut egui::Ui) {
        self.shared
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .staged = None;
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        publish_pointer_diagnostic(ui);
    }

    fn output_hook(&mut self, context: &Context, output: &mut FullOutput) {
        let Some(key) = current_native_output(context) else {
            return;
        };
        let Some(update) = &output.platform_output.accesskit_update else {
            return;
        };
        // Keep egui's delta stream coherent even if a GPU presentation is dropped.
        let tree = self.trees.entry(key.viewport_id()).or_default();
        let mut shared = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !output.pixels_per_point.is_finite() || output.pixels_per_point <= 0.0 {
            shared.error = Some(format!("invalid scale on output {key:?}"));
            return;
        }
        match tree.apply(update) {
            Ok(()) => {
                shared.staged = Some(ViewportSnapshot {
                    key,
                    pixels_per_point: output.pixels_per_point,
                    tree: tree.snapshot_in_points(update, output.pixels_per_point),
                });
            }
            Err(error) => shared.error = Some(error),
        }
        self.shared.1.notify_all();
    }
}

struct PhysicalSmokeApp {
    dockspace: NativeDockspaceApp<SmokePanes>,
    child_surface: Option<SurfaceId>,
    shared: Shared,
    mode: Mode,
}

impl NativeMultiviewApp for PhysicalSmokeApp {
    type Panes = SmokePanes;

    fn dockspace(&self) -> &NativeDockspaceApp<Self::Panes> {
        &self.dockspace
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut NativeFrame<'_>) {
        frame.show(ui);
        self.publish_observation();
        let shared = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.driver_result.is_some() || shared.error.is_some() {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn frame_finished(&mut self, report: NativeFrameReport) {
        let key = report.output;
        let mut shared = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(snapshot) = shared.staged.take()
            && snapshot.key == key
            && report.presentation == SurfacePresentationResult::Presented
        {
            shared.presented.insert(key.viewport_id(), snapshot);
        }
        drop(shared);
        self.publish_observation();
    }
}

impl PhysicalSmokeApp {
    fn publish_observation(&mut self) {
        let root_presented = self.dockspace.is_surface_presented(ROOT_SURFACE);
        let child_location = self.dockspace.with_view(|view| {
            view.item(CHILD_ITEM)
                .map(dockspace::model::DockspaceItemView::surface)
        });
        if let Some(surface) = child_location.filter(|&surface| surface != ROOT_SURFACE) {
            self.child_surface.get_or_insert(surface);
        }
        let first_live = self.child_surface.is_some_and(|surface| {
            child_location == Some(surface) && self.dockspace.is_surface_presented(surface)
        });
        let redocked = self.child_surface.is_some() && child_location == Some(ROOT_SURFACE);
        let retired = self
            .child_surface
            .is_some_and(|surface| redocked && !self.dockspace.is_surface_presented(surface));
        let redock_layout = redocked
            .then(|| {
                self.dockspace.with_view(|view| match self.mode {
                    Mode::Target(RedockTarget::NestedPane(_)) => {
                        nested::observed_redock_layout(view)
                    }
                    Mode::Stationary(_) | Mode::Target(RedockTarget::OverflowBefore) => {
                        observed_anchor_redock_layout(view)
                    }
                    _ => observed_redock_layout(view),
                })
            })
            .flatten();
        let phase = if retired {
            ProductPhase::Retired
        } else if redocked {
            ProductPhase::Redocked
        } else if first_live {
            ProductPhase::ChildFirstLive
        } else if root_presented {
            ProductPhase::RootPresented
        } else {
            ProductPhase::AwaitingRoot
        };
        let observation = ProductObservation {
            phase,
            quiescent: self.dockspace.is_quiescent(),
            redock_layout,
        };
        let mut shared = self.shared.0.lock().unwrap_or_else(PoisonError::into_inner);
        if shared.observation != observation {
            shared.observation = observation;
            eprintln!("physical-smoke: product observation {observation:?}");
        }
        if retired && observation.quiescent {
            shared
                .presented
                .retain(|viewport, _| *viewport == ViewportId::ROOT);
        }
        self.shared.1.notify_all();
    }
}

pub(super) fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mode = Mode::from_env().map_err(io::Error::other)?;
    let mut policy = DockPolicy::default();
    policy.set_allow_native_surfaces(true);
    let mut style = DockStyle::default();
    let layout = match mode {
        Mode::Target(RedockTarget::NestedPane(_)) => nested::smoke_layout(),
        Mode::Stationary(_) | Mode::Target(RedockTarget::OverflowBefore) => anchor_smoke_layout(),
        _ => smoke_layout(),
    };
    if mode.overflow() {
        style.tab_min_width = 400.0;
        style.tab_max_width = 400.0;
    }
    let session = DockspaceSession::from_layout_with_presentation_config(
        layout,
        policy,
        style.presentation_config()?,
    )?;
    let dockspace = NativeDockspaceApp::new(
        egui::Id::unique("egui-native-physical-smoke"),
        session,
        ROOT_SURFACE,
        SmokePanes::new(),
        style,
    )?;
    let shared = Shared::default();
    let context = Context::default();
    // Enable the existing renderer diagnostics for painted docking and tab-strip geometry.
    context.data_mut(|data| {
        data.insert_temp(
            egui::Id::unique("egui-dockspace-native-drag-preview-diagnostic"),
            true,
        );
    });
    context.add_plugin(SemanticOutput {
        shared: Arc::clone(&shared),
        trees: BTreeMap::new(),
    });
    let driver_shared = Arc::clone(&shared);
    let driver_context = context.clone();
    let driver = std::thread::Builder::new()
        .name("dockspace-x11-physical-driver".to_owned())
        .spawn(move || {
            let result = driver::run(&driver_shared, &driver_context, mode);
            driver_shared
                .0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .driver_result = Some(result);
            driver_shared.1.notify_all();
            driver_context.request_repaint_of(ViewportId::ROOT);
        })?;
    let mut app = PhysicalSmokeApp {
        dockspace,
        child_surface: None,
        shared: Arc::clone(&shared),
        mode,
    };
    let result = run_native_multiview(
        NativeRunOptions {
            window: Window::default_attributes()
                .with_title(ROOT_WINDOW_TITLE)
                .with_inner_size(LogicalSize::new(720.0, 520.0))
                .with_position(LogicalPosition::new(48.0, 48.0)),
            configure_event_loop: Some(Box::new(|builder| {
                builder.with_x11();
            })),
            ..Default::default()
        },
        context,
        &mut app,
    );
    if let Err(error) = &result {
        shared
            .0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .error = Some(error.to_string());
        shared.1.notify_all();
    }
    driver
        .join()
        .map_err(|_| io::Error::other("physical XTest driver panicked"))?;
    result?;
    let mut state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(error) = state.error.take() {
        return Err(io::Error::other(error).into());
    }
    state
        .driver_result
        .take()
        .unwrap_or_else(|| {
            Err("native runner exited before the physical journey completed".to_owned())
        })
        .map_err(|message| io::Error::other(message).into())
}

fn smoke_layout() -> DockspaceLayout {
    let root = DockspaceRootLayout::new(
        MAIN_ROOT,
        DockspaceNode::central_tabs_with_selection([MAIN_ITEM, CHILD_ITEM], Some(CHILD_ITEM))
            .expect("the physical drag payload is a valid initial selection"),
    );
    DockspaceLayout::new([DockspaceSurfaceLayout::new(ROOT_SURFACE, root)])
        .expect("the physical smoke layout validates")
}

fn anchor_smoke_layout() -> DockspaceLayout {
    let root = DockspaceRootLayout::new(
        MAIN_ROOT,
        DockspaceNode::central_tabs_with_selection(
            [ANCHOR_ITEM, MAIN_ITEM, CHILD_ITEM],
            Some(CHILD_ITEM),
        )
        .expect("the overflow payload starts selected beside an inactive Main"),
    );
    DockspaceLayout::new([DockspaceSurfaceLayout::new(ROOT_SURFACE, root)])
        .expect("the fixed overflow smoke layout validates")
}

struct SmokePane {
    title: &'static str,
    text: String,
}

struct SmokePanes {
    panes: BTreeMap<ItemId, SmokePane>,
}

impl SmokePanes {
    fn new() -> Self {
        Self {
            panes: [
                (MAIN_ITEM, "Main", "Root docking surface"),
                (CHILD_ITEM, "Child", "Physical drag payload"),
                (
                    ANCHOR_ITEM,
                    "Anchor",
                    "Keep Main inactive after native tear-off",
                ),
                (nested::SIBLING_ITEM, "Sibling", "Unchanged nested sibling"),
            ]
            .into_iter()
            .map(|(item, title, text)| {
                (
                    item,
                    SmokePane {
                        title,
                        text: text.to_owned(),
                    },
                )
            })
            .collect(),
        }
    }
}

impl PaneView for SmokePanes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        self.panes.get(&item).map(|pane| pane.title.into())
    }

    fn ui(&mut self, item: ItemId, ui: &mut egui::Ui) -> egui_dockspace::PaneResponse {
        let Some(pane) = self.panes.get_mut(&item) else {
            ui.label("Missing smoke pane");
            return egui_dockspace::PaneResponse::default();
        };
        if item == MAIN_ITEM || item == ANCHOR_ITEM {
            publish_root_pane_content_diagnostic(ui);
            publish_root_target_diagnostic(ui);
        } else {
            ui.heading(pane.title);
        }
        let response = ui.add_sized(
            ui.available_size(),
            egui::TextEdit::multiline(&mut pane.text)
                .id(egui::Id::unique(("physical-smoke-content", item.get())))
                .desired_width(f32::INFINITY),
        );
        egui_dockspace::PaneResponse::from(&response)
    }
}

fn publish_root_pane_content_diagnostic(ui: &egui::Ui) {
    let pane = ui.max_rect();
    let id = ui.make_persistent_id(("physical-smoke-pane-content", ui.ctx().viewport_id()));
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_value(ROOT_PANE_CONTENT_LABEL);
        node.set_bounds(egui::accesskit::Rect::new(
            f64::from(pane.min.x),
            f64::from(pane.min.y),
            f64::from(pane.max.x),
            f64::from(pane.max.y),
        ));
    });
}

fn publish_root_target_diagnostic(ui: &egui::Ui) {
    let pane = ui.max_rect();
    let ingress = egui::Rect::from_min_max(
        egui::pos2(
            egui::lerp(pane.left()..=pane.right(), 0.1),
            egui::lerp(pane.top()..=pane.bottom(), 0.1),
        ),
        egui::pos2(
            egui::lerp(pane.left()..=pane.right(), 0.2),
            egui::lerp(pane.top()..=pane.bottom(), 0.2),
        ),
    );
    let id = ui.make_persistent_id(("physical-smoke-root-target", ui.ctx().viewport_id()));
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_value(ROOT_TARGET_LABEL);
        node.set_bounds(egui::accesskit::Rect::new(
            f64::from(ingress.min.x),
            f64::from(ingress.min.y),
            f64::from(ingress.max.x),
            f64::from(ingress.max.y),
        ));
    });
}

fn publish_pointer_diagnostic(ui: &egui::Ui) {
    let Some((position, primary_down, shift)) = ui.input(|input| {
        input.pointer.latest_pos().map(|position| {
            (
                position,
                input.pointer.primary_down(),
                input.modifiers.shift,
            )
        })
    }) else {
        return;
    };
    let id = ui.make_persistent_id(("physical-smoke-pointer-diagnostic", ui.ctx().viewport_id()));
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_label(POINTER_DIAGNOSTIC_LABEL);
        node.set_value(if primary_down {
            "primary-down"
        } else {
            "primary-up"
        });
        node.set_description(if shift { "shift-down" } else { "shift-up" });
        node.set_bounds(egui::accesskit::Rect::new(
            f64::from(position.x) - 0.5,
            f64::from(position.y) - 0.5,
            f64::from(position.x) + 0.5,
            f64::from(position.y) + 0.5,
        ));
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn physical_drag_payload_starts_selected() {
        let session = DockspaceSession::from_layout(smoke_layout(), DockPolicy::default())
            .expect("the physical smoke layout should create a session");

        assert!(
            session
                .view()
                .item(CHILD_ITEM)
                .is_some_and(|item| item.is_active())
        );
    }

    #[test]
    fn redock_observation_distinguishes_center_and_ordered_edge_splits() {
        assert_eq!(
            observed_redock_layout(smoke_layout().view()),
            Some(RedockLayout::Center)
        );
        for (axis, first, second, expected) in [
            (
                DockspaceAxis::Horizontal,
                CHILD_ITEM,
                MAIN_ITEM,
                PaneEdgeCase::West,
            ),
            (
                DockspaceAxis::Horizontal,
                MAIN_ITEM,
                CHILD_ITEM,
                PaneEdgeCase::East,
            ),
            (
                DockspaceAxis::Vertical,
                CHILD_ITEM,
                MAIN_ITEM,
                PaneEdgeCase::North,
            ),
            (
                DockspaceAxis::Vertical,
                MAIN_ITEM,
                CHILD_ITEM,
                PaneEdgeCase::South,
            ),
        ] {
            let split = DockspaceNode::equal_split(
                axis,
                [DockspaceNode::tabs([first]), DockspaceNode::tabs([second])],
            )
            .unwrap();
            let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
                ROOT_SURFACE,
                DockspaceRootLayout::new(MAIN_ROOT, split),
            )])
            .unwrap();
            assert_eq!(
                observed_redock_layout(layout.view()),
                Some(RedockLayout::Edge(expected))
            );
        }
        let reversed_center = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            ROOT_SURFACE,
            DockspaceRootLayout::new(MAIN_ROOT, DockspaceNode::tabs([CHILD_ITEM, MAIN_ITEM])),
        )])
        .unwrap();
        assert_eq!(
            observed_redock_layout(reversed_center.view()),
            Some(RedockLayout::TabBefore)
        );
        let uneven = DockspaceLayout::new([DockspaceSurfaceLayout::new(
            ROOT_SURFACE,
            DockspaceRootLayout::new(
                MAIN_ROOT,
                DockspaceNode::split(
                    DockspaceAxis::Vertical,
                    [
                        (DockspaceNode::tabs([CHILD_ITEM]), 0.4),
                        (DockspaceNode::tabs([MAIN_ITEM]), 0.6),
                    ],
                )
                .unwrap(),
            ),
        )])
        .unwrap();
        assert_eq!(observed_redock_layout(uneven.view()), None);
    }
}
