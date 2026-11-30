//! Real XTest gestures driven by semantic snapshots of presented native outputs.

use std::sync::PoisonError;
use std::time::{Duration, Instant};

use egui::{
    Context, ViewportId,
    accesskit::{Action, Role, TreeUpdate},
};

use super::super::app::{
    CHILD_CLOSE_LABEL, CHILD_TAB_LABEL, ProductObservation, ProductPhase, ROOT_TARGET_LABEL,
    ROOT_WINDOW_TITLE, RedockLayout, Shared, SharedState, ViewportSnapshot,
};
use super::super::assertions::{
    LogicalBounds, LogicalPoint, NestedPaneCase, PHYSICAL_TARGET_ENV, POINTER_DIAGNOSTIC_LABEL,
    PaneCenterCase, PaneEdgeCase, PhysicalPoint, SemanticLookupError, SemanticSelector,
    SemanticText, TabHalfCase, actual_guide_hits, choose_outside_points,
    desktop_to_viewport_logical, dock_preview_emission, native_drag_preview_observation,
    nested_pane_point, overflow_tab_geometry, overflow_tab_point, pane_center_geometry,
    pane_center_point, pane_edge_point, point_towards, pointer_observation_for_barrier,
    pointer_observation_matches, semantic_bounds, semantic_node, semantic_tree_summary,
    stationary_overflow_edge_point, stationary_overflow_geometry, tab_drag_point,
    tab_half_geometry, tab_half_point, two_stage_ingress_points, verify_center_preview,
    verify_edge_preview, verify_nested_pane_preview, verify_overflow_tab_preview,
    verify_tab_half_preview, viewport_logical_to_desktop,
};
use super::x11::{StationaryInputBlocker, WindowRecord, X11Desktop, x11_window_is_retired};

const CENTER_GUIDE: &str = "Dockspace center drop guide";
const STATIONARY_ENV: &str = "EGUI_DOCKSPACE_PHYSICAL_STATIONARY";
const SHIFT_ENV: &str = "EGUI_DOCKSPACE_PHYSICAL_SHIFT";
const LOAD_ENV: &str = "EGUI_DOCKSPACE_PHYSICAL_LOAD";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum RedockTarget {
    Guide,
    PaneCenter(PaneCenterCase),
    PaneEdge(PaneEdgeCase),
    TabHalf(TabHalfCase),
    OverflowBefore,
    NestedPane(NestedPaneCase),
}

impl RedockTarget {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "pane-center-a" => Ok(Self::PaneCenter(PaneCenterCase::A)),
            "pane-center-b" => Ok(Self::PaneCenter(PaneCenterCase::B)),
            "pane-center-c" => Ok(Self::PaneCenter(PaneCenterCase::C)),
            "pane-edge-north" => Ok(Self::PaneEdge(PaneEdgeCase::North)),
            "pane-edge-south" => Ok(Self::PaneEdge(PaneEdgeCase::South)),
            "pane-edge-east" => Ok(Self::PaneEdge(PaneEdgeCase::East)),
            "pane-edge-west" => Ok(Self::PaneEdge(PaneEdgeCase::West)),
            "tab-half-before" => Ok(Self::TabHalf(TabHalfCase::Before)),
            "tab-half-after" => Ok(Self::TabHalf(TabHalfCase::After)),
            "overflow-tab-before" => Ok(Self::OverflowBefore),
            _ => NestedPaneCase::parse(value)
                .map(Self::NestedPane)
                .ok_or_else(|| format!("invalid {PHYSICAL_TARGET_ENV}={value:?}")),
        }
    }

    const fn name(self) -> &'static str {
        match self {
            Self::Guide => "guide-control",
            Self::PaneCenter(case) => case.name(),
            Self::PaneEdge(case) => case.name(),
            Self::TabHalf(case) => case.name(),
            Self::OverflowBefore => "overflow-tab-before",
            Self::NestedPane(case) => case.name(),
        }
    }

    const fn expected_layout(self) -> RedockLayout {
        match self {
            Self::Guide | Self::PaneCenter(_) | Self::TabHalf(TabHalfCase::After) => {
                RedockLayout::Center
            }
            Self::PaneEdge(case) => RedockLayout::Edge(case),
            Self::TabHalf(TabHalfCase::Before) => RedockLayout::TabBefore,
            Self::OverflowBefore => RedockLayout::OverflowBefore,
            Self::NestedPane(case) => RedockLayout::Nested(case),
        }
    }

    fn point(self, scene: &Scene) -> Result<PhysicalPoint, String> {
        let bounds = scene.window.bounds;
        let pixels = scene.output.pixels_per_point;
        let tree = &scene.output.tree;
        if self == Self::Guide {
            return scene.to_desktop(center_guide(tree)?.center());
        }
        let guides = actual_guide_hits(tree).map_err(debug_error)?;
        let result = match self {
            Self::PaneCenter(case) => pane_center_point(
                case,
                pane_center_geometry(tree).map_err(debug_error)?,
                bounds,
                pixels,
                &guides,
            ),
            Self::PaneEdge(case) => pane_edge_point(
                case,
                pane_center_geometry(tree).map_err(debug_error)?,
                bounds,
                pixels,
                &guides,
            ),
            Self::TabHalf(case) => tab_half_point(
                case,
                tab_half_geometry(tree).map_err(debug_error)?,
                bounds,
                pixels,
                &guides,
            ),
            Self::OverflowBefore => overflow_tab_point(
                overflow_tab_geometry(tree).map_err(debug_error)?,
                bounds,
                pixels,
                &guides,
            ),
            Self::NestedPane(case) => nested_pane_point(
                case,
                pane_center_geometry(tree).map_err(debug_error)?,
                tab_half_geometry(tree).map_err(debug_error)?,
                bounds,
                pixels,
                &guides,
            ),
            Self::Guide => unreachable!("handled before requiring a full guide cluster"),
        };
        result.map(|(point, _)| point).map_err(debug_error)
    }

    fn verify_preview(self, scene: &Scene) -> Result<(), String> {
        let tree = &scene.output.tree;
        let Some(preview) = dock_preview_emission(tree).map_err(debug_error)? else {
            return Err("target output lacks the painted dock preview".into());
        };
        let pixels = scene.output.pixels_per_point;
        let result = match self {
            Self::Guide => return Ok(()),
            Self::PaneCenter(_) => verify_center_preview(
                pane_center_geometry(tree).map_err(debug_error)?,
                preview,
                pixels,
            ),
            Self::PaneEdge(case) => verify_edge_preview(
                case,
                pane_center_geometry(tree).map_err(debug_error)?,
                preview,
                pixels,
            ),
            Self::TabHalf(case) => verify_tab_half_preview(
                case,
                tab_half_geometry(tree).map_err(debug_error)?,
                preview,
                pixels,
            ),
            Self::OverflowBefore => verify_overflow_tab_preview(
                overflow_tab_geometry(tree).map_err(debug_error)?,
                preview,
                pixels,
            ),
            Self::NestedPane(case) => verify_nested_pane_preview(
                case,
                pane_center_geometry(tree).map_err(debug_error)?,
                tab_half_geometry(tree).map_err(debug_error)?,
                preview,
                pixels,
            ),
        };
        result.map_err(debug_error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Stationary {
    Positive,
    Negative,
    Overflow,
    OverflowCancel,
}

#[derive(Clone, Copy, Debug)]
pub(in super::super) enum Mode {
    Target(RedockTarget),
    PointerLoad(RedockTarget),
    Shift,
    Stationary(Stationary),
}

impl Mode {
    pub(in super::super) fn from_env() -> Result<Self, String> {
        let target = env_value(PHYSICAL_TARGET_ENV)?
            .map(|value| RedockTarget::parse(&value))
            .transpose()?;
        let load = env_value(LOAD_ENV)?;
        let shift = env_value(SHIFT_ENV)?;
        let stationary = env_value(STATIONARY_ENV)?;
        match (
            target,
            load.as_deref(),
            shift.as_deref(),
            stationary.as_deref(),
        ) {
            (target, None, None, None) => Ok(Self::Target(target.unwrap_or(RedockTarget::Guide))),
            (Some(target @ RedockTarget::PaneCenter(_)), Some("1khz"), None, None) => {
                Ok(Self::PointerLoad(target))
            }
            (Some(RedockTarget::PaneCenter(PaneCenterCase::A)), None, Some("1"), None) => {
                Ok(Self::Shift)
            }
            (None, None, None, Some(value)) => match value {
                "positive" => Ok(Self::Stationary(Stationary::Positive)),
                "negative" => Ok(Self::Stationary(Stationary::Negative)),
                "overflow" => Ok(Self::Stationary(Stationary::Overflow)),
                "overflow-cancel" => Ok(Self::Stationary(Stationary::OverflowCancel)),
                _ => Err(format!("invalid {STATIONARY_ENV}={value:?}")),
            },
            _ => Err(format!(
                "incompatible physical smoke options: target={target:?} load={load:?} shift={shift:?} stationary={stationary:?}"
            )),
        }
    }

    pub(in super::super) const fn target(self) -> RedockTarget {
        match self {
            Self::Target(target) | Self::PointerLoad(target) => target,
            Self::Shift => RedockTarget::PaneCenter(PaneCenterCase::A),
            Self::Stationary(_) => RedockTarget::Guide,
        }
    }

    pub(in super::super) const fn overflow(self) -> bool {
        matches!(self.target(), RedockTarget::OverflowBefore)
            || matches!(
                self,
                Self::Stationary(Stationary::Overflow | Stationary::OverflowCancel)
            )
    }

    const fn expected_layout(self) -> RedockLayout {
        match self {
            Self::Stationary(_) => RedockLayout::StationaryCenter,
            _ => self.target().expected_layout(),
        }
    }
}

fn env_value(name: &str) -> Result<Option<String>, String> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(error) => Err(format!("{name}: {error}")),
    }
}

struct Scene {
    output: ViewportSnapshot,
    window: WindowRecord,
}

impl Scene {
    fn to_desktop(&self, point: LogicalPoint) -> Result<PhysicalPoint, String> {
        viewport_logical_to_desktop(self.window.bounds, self.output.pixels_per_point, point)
            .map_err(debug_error)
    }

    fn sequence(&self) -> u64 {
        self.output.key.sequence()
    }

    fn same_geometry(&self, other: &Self) -> bool {
        self.window.window == other.window.window
            && self.window.bounds == other.window.bounds
            && self.output.pixels_per_point.to_bits() == other.output.pixels_per_point.to_bits()
    }
}

struct Driver<'a> {
    shared: &'a Shared,
    context: &'a Context,
    desktop: X11Desktop,
    deadline: Instant,
}

pub(in super::super) fn run(shared: &Shared, context: &Context, mode: Mode) -> Result<(), String> {
    let driver = Driver {
        shared,
        context,
        desktop: X11Desktop::connect()?,
        deadline: Instant::now() + Duration::from_secs(35),
    };
    eprintln!(
        "physical-smoke: target-case={} mode={mode:?}",
        mode.target().name()
    );
    let root = driver
        .product("root presentation", |state| {
            state.phase == ProductPhase::RootPresented
        })
        .and_then(|_| {
            driver.scene(
                ViewportId::ROOT,
                0,
                "presented Root Child tab",
                has_child_tab,
            )
        })?;
    if root.window.title != ROOT_WINDOW_TITLE {
        return Err(format!(
            "unexpected physical Root window title {:?}",
            root.window.title
        ));
    }
    driver
        .drag_out(&root)
        .map_err(|error| format!("drag-out: {error}"))?;

    driver.product("Child first live", |state| {
        state.phase == ProductPhase::ChildFirstLive
    })?;
    let child = driver.scene(None, 0, "presented native Child tab", has_child_tab)?;
    let watcher = driver.desktop.watch_destroy(child.window.window)?;
    if mode.target() == RedockTarget::OverflowBefore {
        driver.prepare_overflow()?;
    }
    driver
        .drag_back(&child, mode)
        .map_err(|error| format!("redock: {error}"))?;

    let final_state = driver.product("redock, retirement and quiescence", |state| {
        state.phase == ProductPhase::Retired && state.quiescent
    })?;
    if final_state.redock_layout != Some(mode.expected_layout()) {
        return Err(format!(
            "expected layout {:?}, observed {final_state:?}",
            mode.expected_layout()
        ));
    }
    watcher.wait(driver.deadline)?;
    driver.wait("EWMH retirement of the exact Child", || {
        x11_window_is_retired(&driver.desktop.process_windows()?, &child.window)
            .map(|gone| gone.then_some(()))
    })?;
    let root_after = driver.scene(
        ViewportId::ROOT,
        root.sequence(),
        "redocked tab in the original Root",
        has_child_tab,
    )?;
    if root_after.window.window != root.window.window {
        return Err("redock replaced the original X11 Root".into());
    }
    let tab = tab_point(&root_after, CHILD_TAB_LABEL, CHILD_CLOSE_LABEL)?;
    driver.desktop.move_pointer(tab)?;
    driver.pointer(&root_after, tab, false)?;
    eprintln!(
        "physical-smoke: target-case={} verified held previews, exact layout, DestroyNotify, and quiescence",
        mode.target().name()
    );
    Ok(())
}

impl Driver<'_> {
    fn state(&self) -> std::sync::MutexGuard<'_, SharedState> {
        self.shared.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<T>(
        &self,
        label: &str,
        mut ready: impl FnMut() -> Result<Option<T>, String>,
    ) -> Result<T, String> {
        let deadline = self.deadline.min(Instant::now() + Duration::from_secs(5));
        loop {
            if let Some(error) = self.state().error.clone() {
                return Err(format!("{label}: {error}"));
            }
            if let Some(value) = ready()? {
                return Ok(value);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let state = self.state();
                let trees = state
                    .presented
                    .values()
                    .map(|snapshot| (snapshot.key, semantic_tree_summary(&snapshot.tree)))
                    .collect::<Vec<_>>();
                return Err(format!(
                    "{label} timed out; product={:?}; presented={trees:?}",
                    state.observation
                ));
            }
            drop(
                self.shared
                    .1
                    .wait_timeout(self.state(), remaining.min(Duration::from_millis(15)))
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }

    fn product(
        &self,
        label: &str,
        ready: impl Fn(ProductObservation) -> bool,
    ) -> Result<ProductObservation, String> {
        self.context.request_repaint_of(ViewportId::ROOT);
        self.wait(label, || {
            let observation = self.state().observation;
            Ok(ready(observation).then_some(observation))
        })
    }

    // None selects the single Child of this fixture. The XID must appear in the WM's
    // process-owned inventory before its semantic geometry can drive real input.
    fn scene(
        &self,
        viewport: impl Into<Option<ViewportId>>,
        after: u64,
        label: &str,
        ready: impl Fn(&TreeUpdate) -> Result<bool, String>,
    ) -> Result<Scene, String> {
        let viewport = viewport.into();
        if let Some(viewport) = viewport {
            self.context.request_repaint_of(viewport);
        }
        self.wait(label, || {
            let snapshot = {
                let shared = self.state();
                match viewport {
                    Some(id) => shared.presented.get(&id),
                    None => shared
                        .presented
                        .iter()
                        .find(|(id, _)| **id != ViewportId::ROOT)
                        .map(|(_, output)| output),
                }
                .filter(|output| output.key.sequence() > after)
                .cloned()
            };
            let Some(output) = snapshot else {
                return Ok(None);
            };
            if !ready(&output.tree)? {
                return Ok(None);
            }
            let xid = u64::from(output.key.window_id());
            let Some(window) = self
                .desktop
                .process_windows()?
                .into_iter()
                .find(|window| u64::from(window.window) == xid)
            else {
                return Ok(None);
            };
            Ok(Some(Scene { output, window }))
        })
    }

    fn pointer(
        &self,
        before: &Scene,
        point: PhysicalPoint,
        pressed: bool,
    ) -> Result<Scene, String> {
        self.desktop.assert_pointer(point, Some(pressed))?;
        let position = desktop_to_viewport_logical(
            before.window.bounds,
            before.output.pixels_per_point,
            point,
        )
        .map_err(debug_error)?;
        let label = format!(
            "new presented pointer state on {:?} after desktop {point:?}, local {position:?}, pressed={pressed}",
            before.output.key,
        );
        let scene = self.scene(
            before.output.key.viewport_id(),
            before.sequence(),
            &label,
            |tree| {
                Ok(
                    pointer_observation_for_barrier(tree)?.is_some_and(|observed| {
                        pointer_observation_matches(
                            observed,
                            position,
                            pressed,
                            before.output.pixels_per_point,
                        )
                    }),
                )
            },
        )?;
        if !before.same_geometry(&scene) {
            return Err("pointer sample used a changed window geometry or DPI".into());
        }
        Ok(scene)
    }

    fn drag_out(&self, root: &Scene) -> Result<(), String> {
        let tab = selector_bounds(
            &root.output.tree,
            Role::Tab,
            SemanticText::Label(CHILD_TAB_LABEL),
        )?;
        let source = tab_point(root, CHILD_TAB_LABEL, CHILD_CLOSE_LABEL)?;
        let work_area = self.desktop.work_area()?;
        let windows = self.desktop.process_windows()?;
        let (outside, routed) =
            choose_outside_points(work_area, windows.iter().map(|window| window.bounds))
                .ok_or_else(|| format!("no two unobstructed outside points in {work_area:?}"))?;
        self.desktop.move_pointer(source)?;
        let hovered = self.pointer(root, source, false)?;
        let provisional_retirement = self.while_pressed(|| {
            let pressed = self.pointer(&hovered, source, true)?;
            let threshold = threshold(&pressed, tab, source, outside);
            self.desktop.move_pointer(threshold)?;
            let started = self.pointer(&pressed, threshold, true)?;
            self.desktop.move_pointer(outside)?;
            let ingress = self.pointer(&started, outside, true)?;
            let preview = if native_drag_preview_observation(&ingress.output.tree)? {
                ingress
            } else {
                self.scene(
                    ViewportId::ROOT,
                    ingress.sequence(),
                    "presented native drag preview",
                    native_drag_preview_observation,
                )?
            };
            let provisional = self.wait("visible X11 provisional window", || {
                self.desktop.provisional_window()
            })?;
            // Placement-only motion is consumed without another source egui pass.
            self.desktop.move_pointer(routed)?;
            let followed = self.wait("provisional window follows the held pointer", || {
                Ok(self.desktop.provisional_window()?.filter(|window| {
                    window.window == provisional.window
                        && (window.bounds.min_x != provisional.bounds.min_x
                            || window.bounds.min_y != provisional.bounds.min_y)
                }))
            })?;
            self.desktop.assert_pointer(routed, Some(true))?;
            eprintln!(
                "physical-smoke: held drag-out preview at {:?}; provisional XID {} moved from {:?} to {:?}",
                preview.output.key, provisional.window, provisional.bounds, followed.bounds
            );
            self.desktop.watch_destroy(provisional.window)
        })?;
        self.desktop.assert_pointer(routed, Some(false))?;
        provisional_retirement.wait(self.deadline)
    }

    fn drag_back(&self, child: &Scene, mode: Mode) -> Result<(), String> {
        let root = self.scene(ViewportId::ROOT, 0, "root pane ingress geometry", |tree| {
            has_bounds(tree, Role::Label, SemanticText::Value(ROOT_TARGET_LABEL))
        })?;
        let marker = selector_bounds(
            &root.output.tree,
            Role::Label,
            SemanticText::Value(ROOT_TARGET_LABEL),
        )?;
        let (first, routed) = two_stage_ingress_points(marker);
        let first = root.to_desktop(first)?;
        let routed = root.to_desktop(routed)?;
        if first == routed || child.window.bounds.contains(routed) {
            return Err(
                "root ingress does not cross from the Child to distinct points in Root".into(),
            );
        }
        let tab = selector_bounds(
            &child.output.tree,
            Role::Tab,
            SemanticText::Label(CHILD_TAB_LABEL),
        )?;
        let source = tab_point(child, CHILD_TAB_LABEL, CHILD_CLOSE_LABEL)?;
        self.desktop.move_pointer(source)?;
        let hovered = self.pointer(child, source, false)?;
        let point = self.while_pressed(|| {
            let pressed = self.pointer(&hovered, source, true)?;
            // Cross the gesture threshold inside the native client before entering Root.
            let inside = PhysicalPoint {
                x: source.x,
                y: pressed.window.bounds.max_y - 1,
            };
            let threshold = threshold(&pressed, tab, source, inside);
            self.desktop.move_pointer(threshold)?;
            self.desktop.assert_pointer(threshold, Some(true))?;
            // The whole Child is now input-passthrough. Winit's CursorLeft clears
            // egui's local cursor while the native drag remains held.
            let started = self.scene(
                child.output.key.viewport_id(),
                pressed.sequence(),
                "presented Child after handing off its local cursor",
                |tree| Ok(pointer_observation_for_barrier(tree)?.is_none()),
            )?;
            self.desktop.move_pointer(first)?;
            let first_source = self.pointer(&started, first, true)?;
            self.desktop.move_pointer(routed)?;
            let routed_source = self.pointer(&first_source, routed, true)?;
            let mut ingress = self.scene(
                ViewportId::ROOT,
                root.sequence(),
                "presented target guides",
                |tree| has_bounds(tree, Role::Label, SemanticText::Label(CENTER_GUIDE)),
            )?;
            if let Mode::Stationary(stationary) = mode {
                self.stationary(&routed_source, &ingress, routed, stationary)?;
                ingress = self.scene(
                    ViewportId::ROOT,
                    ingress.sequence(),
                    "target guides after stationary hold",
                    |tree| has_bounds(tree, Role::Label, SemanticText::Label(CENTER_GUIDE)),
                )?;
            }
            let target = mode.target();
            let point = target.point(&ingress)?;
            if point == routed {
                return Err("root ingress and final drop must be distinct physical points".into());
            }
            let preview = self.move_to_preview(
                &routed_source,
                &ingress,
                point,
                target,
                matches!(mode, Mode::PointerLoad(_)),
            )?;
            let preview = if matches!(mode, Mode::Shift) {
                self.shift_pause(&routed_source, &preview, point, routed, target)?
            } else {
                preview
            };
            self.desktop.assert_pointer(point, Some(true))?;
            eprintln!(
                "physical-smoke: held redock preview at {:?}",
                preview.output.key
            );
            Ok(point)
        })?;
        self.desktop.assert_pointer(point, Some(false))
    }

    fn move_to_preview(
        &self,
        source: &Scene,
        before: &Scene,
        point: PhysicalPoint,
        target: RedockTarget,
        load: bool,
    ) -> Result<Scene, String> {
        if load {
            let nearby = PhysicalPoint {
                x: point.x + 1,
                ..point
            };
            // A one-pixel excursion remains inside the target's validated two-pixel margin.
            for index in 0..1_000 {
                let next = Instant::now() + Duration::from_millis(1);
                self.desktop
                    .move_pointer(if index % 2 == 0 { nearby } else { point })?;
                std::thread::sleep(next.saturating_duration_since(Instant::now()));
            }
            eprintln!("physical-smoke: injected 1000 checked XTest moves at a 1 ms cadence");
        } else {
            self.desktop.move_pointer(point)?;
        }
        self.pointer(source, point, true)?;
        let preview = self.scene(
            ViewportId::ROOT,
            before.sequence(),
            "presented dock preview",
            |tree| Ok(dock_preview_emission(tree).map_err(debug_error)?.is_some()),
        )?;
        if target.point(&preview)? != point || !before.same_geometry(&preview) {
            return Err("the exact dock target moved before release".into());
        }
        target.verify_preview(&preview)?;
        Ok(preview)
    }

    fn shift_pause(
        &self,
        child: &Scene,
        preview: &Scene,
        point: PhysicalPoint,
        ingress: PhysicalPoint,
        target: RedockTarget,
    ) -> Result<Scene, String> {
        let child_viewport = child.output.key.viewport_id();
        let mut shift = self.desktop.press_shift_left()?;
        let shifted = self.scene(
            child_viewport,
            child.sequence(),
            "Child observed held Shift",
            |tree| pointer_shift(tree, true),
        )?;
        let hidden = self.scene(
            ViewportId::ROOT,
            preview.sequence(),
            "Shift cleared the presented preview",
            no_preview,
        )?;
        self.desktop.assert_pointer(point, Some(true))?;
        shift.release()?;
        self.scene(
            child_viewport,
            shifted.sequence(),
            "Child observed Shift release",
            |tree| pointer_shift(tree, false),
        )?;
        self.scene(
            ViewportId::ROOT,
            hidden.sequence(),
            "preview cleared until fresh motion",
            no_preview,
        )?;
        self.desktop.assert_pointer(point, Some(true))?;
        self.desktop.move_pointer(ingress)?;
        let resumed = self.scene(
            ViewportId::ROOT,
            hidden.sequence(),
            "root guides after fresh motion",
            |tree| has_bounds(tree, Role::Label, SemanticText::Label(CENTER_GUIDE)),
        )?;
        self.move_to_preview(child, &resumed, point, target, false)
    }

    fn stationary(
        &self,
        source: &Scene,
        before: &Scene,
        ingress: PhysicalPoint,
        mode: Stationary,
    ) -> Result<(), String> {
        let config = egui_dockspace::DockStyle::default()
            .presentation_config()
            .map_err(debug_error)?;
        if matches!(mode, Stationary::Overflow | Stationary::OverflowCancel) {
            let initial = stationary_overflow_geometry(&before.output.tree).map_err(debug_error)?;
            let guides = actual_guide_hits(&before.output.tree).map_err(debug_error)?;
            let (point, _) = stationary_overflow_edge_point(
                initial,
                before.window.bounds,
                before.output.pixels_per_point,
                config.tab_strip_edge_scroll_band(),
                &guides,
            )
            .map_err(debug_error)?;
            let step = config.tab_strip_scroll_line_extent();
            if initial.maximum - initial.offset < step * 2.0 {
                return Err(format!(
                    "stationary overflow needs room for two scroll steps: {initial:?}"
                ));
            }
            self.desktop.move_pointer(point)?;
            let first = self.scene(
                ViewportId::ROOT,
                before.sequence(),
                "first stationary scroll",
                |tree| {
                    Ok(stationary_overflow_geometry(tree)
                        .is_ok_and(|view| view.offset >= initial.offset + step))
                },
            )?;
            self.desktop.assert_pointer(point, Some(true))?;
            if mode == Stationary::Overflow {
                self.scene(
                    ViewportId::ROOT,
                    first.sequence(),
                    "second stationary scroll without input",
                    |tree| {
                        Ok(stationary_overflow_geometry(tree)
                            .is_ok_and(|view| view.offset >= initial.offset + step * 2.0))
                    },
                )?;
                self.desktop.assert_pointer(point, Some(true))?;
            } else {
                self.desktop.move_pointer(ingress)?;
                self.pointer(source, ingress, true)?;
                let resumed = self.scene(
                    ViewportId::ROOT,
                    first.sequence(),
                    "scroll exit presentation",
                    |tree| has_bounds(tree, Role::Label, SemanticText::Value(ROOT_TARGET_LABEL)),
                )?;
                let offset = stationary_overflow_geometry(&resumed.output.tree)
                    .map_err(debug_error)?
                    .offset;
                std::thread::sleep(
                    config
                        .tab_strip_edge_scroll_interval()
                        .ok_or("stationary scrolling disabled")?
                        * 2,
                );
                let after_hold = self.latest_root_sequence();
                self.scene(
                    ViewportId::ROOT,
                    after_hold.max(resumed.sequence()),
                    "no stationary scroll after exit",
                    |tree| {
                        let later = stationary_overflow_geometry(tree).map_err(debug_error)?;
                        if later.offset.to_bits() != offset.to_bits() {
                            return Err(format!(
                                "scroll continued after exit: {offset} -> {}",
                                later.offset
                            ));
                        }
                        Ok(true)
                    },
                )?;
                self.desktop.assert_pointer(ingress, Some(true))?;
            }
        } else {
            if main_selected(&before.output.tree)? {
                return Err("stationary journey started with Main already selected".into());
            }
            let point = tab_point(before, "Main", "Close Main")?;
            let moved_at = Instant::now();
            self.desktop.move_pointer(point)?;
            let entered = self.pointer(source, point, true)?;
            let dwell = config
                .hover_selection_delay()
                .ok_or("hover selection disabled")?;
            if mode == Stationary::Negative {
                let blocker = StationaryInputBlocker::new(point)?;
                std::thread::sleep(dwell * 2);
                let after_hold = self.latest_root_sequence();
                self.scene(
                    ViewportId::ROOT,
                    after_hold,
                    "foreign hover lost the dwell target",
                    |tree| {
                        if main_selected(tree)? {
                            return Err(
                                "covered Main was selected through a foreign X11 window".into()
                            );
                        }
                        Ok(true)
                    },
                )?;
                self.desktop.assert_pointer(point, Some(true))?;
                drop(blocker);
            } else {
                self.scene(
                    ViewportId::ROOT,
                    before.sequence().max(entered.sequence()),
                    "inactive Main selected without another motion",
                    main_selected,
                )?;
                if moved_at.elapsed() < dwell {
                    return Err("Main selected before the configured stationary dwell".into());
                }
                self.desktop.assert_pointer(point, Some(true))?;
            }
        }
        self.desktop.move_pointer(ingress)?;
        self.desktop.assert_pointer(ingress, Some(true))
    }

    fn latest_root_sequence(&self) -> u64 {
        self.state()
            .presented
            .get(&ViewportId::ROOT)
            .map_or(0, |snapshot| snapshot.key.sequence())
    }

    fn prepare_overflow(&self) -> Result<(), String> {
        let root = self.scene(ViewportId::ROOT, 0, "overflow scroll controls", |tree| {
            has_bounds(
                tree,
                Role::Button,
                SemanticText::Label("Scroll tabs backward"),
            )
        })?;
        let root = self.click(&root, Role::Button, "Scroll tabs backward")?;
        let root = self.click(&root, Role::Tab, "Main")?;
        let root = self.click(&root, Role::Button, "Scroll tabs backward")?;
        self.scene(
            ViewportId::ROOT,
            root.sequence(),
            "selected clipped Main",
            |tree| Ok(overflow_tab_geometry(tree).is_ok()),
        )?;
        Ok(())
    }

    fn click(&self, before: &Scene, role: Role, label: &'static str) -> Result<Scene, String> {
        let point = if role == Role::Tab {
            tab_point(before, label, "Close Main")?
        } else {
            before.to_desktop(
                selector_bounds(&before.output.tree, role, SemanticText::Label(label))?.center(),
            )?
        };
        self.desktop.move_pointer(point)?;
        let hovered = self.pointer(before, point, false)?;
        let pressed = self.while_pressed(|| self.pointer(&hovered, point, true))?;
        self.pointer(&pressed, point, false)
    }

    fn while_pressed<T>(&self, perform: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let result = self
            .desktop
            .set_primary_button(true)
            .and_then(|()| perform());
        let release = self.desktop.set_primary_button(false);
        match (result, release) {
            (Ok(value), Ok(())) => Ok(value),
            (Err(error), Ok(())) | (Ok(_), Err(error)) => Err(error),
            (Err(error), Err(release)) => {
                Err(format!("{error}; primary button release failed: {release}"))
            }
        }
    }
}

fn threshold(
    scene: &Scene,
    tab: LogicalBounds,
    from: PhysicalPoint,
    to: PhysicalPoint,
) -> PhysicalPoint {
    point_towards(
        from,
        to,
        ((tab.max_y - tab.min_y) * f64::from(scene.output.pixels_per_point)).max(16.0),
    )
}

fn selector_bounds(
    tree: &TreeUpdate,
    role: Role,
    text: SemanticText<'_>,
) -> Result<LogicalBounds, String> {
    semantic_bounds(tree, SemanticSelector { role, text }).map_err(debug_error)
}

fn has_bounds(tree: &TreeUpdate, role: Role, text: SemanticText<'_>) -> Result<bool, String> {
    match semantic_bounds(tree, SemanticSelector { role, text }) {
        Ok(_) => Ok(true),
        Err(SemanticLookupError::Missing) => Ok(false),
        Err(error) => Err(debug_error(error)),
    }
}

fn has_child_tab(tree: &TreeUpdate) -> Result<bool, String> {
    has_bounds(tree, Role::Tab, SemanticText::Label(CHILD_TAB_LABEL))
}

fn center_guide(tree: &TreeUpdate) -> Result<LogicalBounds, String> {
    let selector = SemanticSelector {
        role: Role::Label,
        text: SemanticText::Label(CENTER_GUIDE),
    };
    let node = semantic_node(tree, selector).map_err(debug_error)?;
    if node.supports_action(Action::Click) || node.supports_action(Action::Focus) {
        return Err("center guide must remain a passive diagnostic".into());
    }
    semantic_bounds(tree, selector).map_err(debug_error)
}

fn main_selected(tree: &TreeUpdate) -> Result<bool, String> {
    let node = semantic_node(
        tree,
        SemanticSelector {
            role: Role::Tab,
            text: SemanticText::Label("Main"),
        },
    )
    .map_err(debug_error)?;
    Ok(node.is_selected().unwrap_or(false))
}

fn pointer_shift(tree: &TreeUpdate, shifted: bool) -> Result<bool, String> {
    let selector = SemanticSelector {
        role: Role::Label,
        text: SemanticText::Label(POINTER_DIAGNOSTIC_LABEL),
    };
    match semantic_node(tree, selector) {
        Ok(node) => Ok(node.value() == Some("primary-down")
            && node.description() == Some(if shifted { "shift-down" } else { "shift-up" })),
        Err(SemanticLookupError::Missing) => Ok(false),
        Err(error) => Err(debug_error(error)),
    }
}

fn no_preview(tree: &TreeUpdate) -> Result<bool, String> {
    Ok(dock_preview_emission(tree).map_err(debug_error)?.is_none())
}

fn tab_point(scene: &Scene, label: &str, close: &str) -> Result<PhysicalPoint, String> {
    let tree = &scene.output.tree;
    let tab = selector_bounds(tree, Role::Tab, SemanticText::Label(label))?;
    let close = match semantic_bounds(
        tree,
        SemanticSelector {
            role: Role::Button,
            text: SemanticText::Label(close),
        },
    ) {
        Ok(bounds) => Some(bounds),
        Err(SemanticLookupError::Missing) => None,
        Err(error) => return Err(debug_error(error)),
    };
    scene.to_desktop(
        tab_drag_point(tab, close).ok_or_else(|| format!("no safe point on {label} tab"))?,
    )
}

fn debug_error(error: impl std::fmt::Debug) -> String {
    format!("{error:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_targets_expect_distinct_layouts() {
        for case in [NestedPaneCase::Center, NestedPaneCase::West] {
            let target = RedockTarget::parse(case.name()).unwrap();
            assert_eq!(target, RedockTarget::NestedPane(case));
            assert_eq!(target.expected_layout(), RedockLayout::Nested(case));
        }
    }
}
