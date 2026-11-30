//! Three real managed child windows orbit an application-owned central Sun.
//! Run with `--smoke` for a finite create, move, programmatic recovery and recreate journey.

use dockspace::model::DockMoveTarget;

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dockspace::geometry::{LogicalRect, PhysicalRect};
use dockspace::model::{
    DockMoveSource, DockspaceActionOutcome, DockspaceContainedLayout, DockspaceLayout,
    DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, FloatingPresentationId, ItemId,
    NativeWindowPlacement, RootId, SurfaceId,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::DockspaceSession;
use egui_dockspace::{DockStyle, DockspaceActionStatus};
use egui_dockspace_native::{
    NativeActionReceipt, NativeActionStatus, NativeCommand, NativeDockspaceApp, NativeFrame,
    NativeMultiviewApp, NativeRunOptions, run_native_multiview,
};
use winit::raw_window_handle::HasDisplayHandle;
use winit::{dpi::LogicalSize, window::Window};

#[path = "solar_system/orbit.rs"]
mod orbit;
#[path = "solar_system/panes.rs"]
mod panes;
#[path = "solar_system/smoke.rs"]
mod smoke;

use orbit::{AnimationClock, GeometryAvailability, WindowGeometry};
use panes::{Observation, Panes};

const ROOT_SURFACE: SurfaceId = SurfaceId::new(1);
const SUN: ItemId = ItemId::new(1);
const CHILD_SIZE: egui::Vec2 = egui::vec2(210.0, 150.0);

struct Planet {
    item: ItemId,
    name: &'static str,
    color: egui::Color32,
    phase: f32,
    lane: f32,
}

const PLANETS: [Planet; 3] = [
    Planet {
        item: ItemId::new(2),
        name: "Mercury",
        color: egui::Color32::from_rgb(146, 144, 158),
        phase: 0.0,
        lane: 0.0,
    },
    Planet {
        item: ItemId::new(3),
        name: "Venus",
        color: egui::Color32::from_rgb(203, 131, 77),
        phase: std::f32::consts::TAU / 3.0,
        lane: 8.0,
    },
    Planet {
        item: ItemId::new(4),
        name: "Earth",
        color: egui::Color32::from_rgb(65, 141, 188),
        phase: std::f32::consts::TAU * 2.0 / 3.0,
        lane: 16.0,
    },
];

type SmokeResult = Arc<Mutex<Option<Result<(), String>>>>;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let smoke_mode = std::env::args().any(|argument| argument == "--smoke");
    let outcome: SmokeResult = Arc::default();
    let mut policy = DockPolicy::default();
    policy.set_allow_native_surfaces(true);
    let style = DockStyle::default();
    let session = DockspaceSession::from_layout_with_presentation_config(
        initial_layout(),
        policy,
        style.presentation_config()?,
    )?;
    let dockspace = NativeDockspaceApp::new(
        egui::Id::unique("solar-system"),
        session,
        ROOT_SURFACE,
        Panes::default(),
        style,
    )?;
    let mut app = SolarApp {
        dockspace,
        queue: (0..PLANETS.len()).collect(),
        launch: None,
        receipt: None,
        last_frame: Instant::now(),
        animation: AnimationClock::default(),
        status: "Launching three planet windows…".to_owned(),
        smoke: smoke_mode.then(|| smoke::Smoke::new(Arc::clone(&outcome))),
    };
    let context = egui::Context::default();
    context.set_theme(egui::Theme::Light);
    run_native_multiview(
        NativeRunOptions {
            window: Window::default_attributes()
                .with_title("Dockspace · Solar system")
                .with_inner_size(LogicalSize::new(500.0, 300.0))
                .with_min_inner_size(LogicalSize::new(400.0, 250.0)),
            centered: true,
            ..Default::default()
        },
        context,
        &mut app,
    )?;
    if smoke_mode {
        let result = outcome
            .lock()
            .map_err(|_| std::io::Error::other("solar smoke result lock was poisoned"))?
            .take()
            .unwrap_or_else(|| Err("application closed before the smoke journey completed".into()));
        result.map_err(std::io::Error::other)?;
    }
    Ok(())
}

fn initial_layout() -> DockspaceLayout {
    let mut surface = DockspaceSurfaceLayout::new(
        ROOT_SURFACE,
        DockspaceRootLayout::new(RootId::new(1), DockspaceNode::central_tabs([SUN])),
    );
    for (planet, offset) in PLANETS.iter().zip([0.0, 1.0, 2.0]) {
        let id = planet.item.get();
        surface = surface.with_contained(DockspaceContainedLayout::new(
            FloatingPresentationId::new(id),
            DockspaceRootLayout::new(RootId::new(id), DockspaceNode::tabs([planet.item])),
            LogicalRect::new(45.0 + offset * 65.0, 40.0 + offset * 30.0, 210.0, 150.0)
                .expect("the initial contained bounds are valid"),
        ));
    }
    DockspaceLayout::new([surface]).expect("the Sun and three distinct planets form a valid layout")
}

struct SolarApp {
    dockspace: NativeDockspaceApp<Panes>,
    queue: VecDeque<usize>,
    launch: Option<Launch>,
    receipt: Option<NativeActionReceipt>,
    last_frame: Instant,
    animation: AnimationClock,
    status: String,
    smoke: Option<smoke::Smoke>,
}

#[derive(Clone, Copy)]
enum Launch {
    AwaitingOutcome { planet: usize },
    AwaitingPresentation { planet: usize, surface: SurfaceId },
}

#[derive(Clone, Copy, Debug)]
struct LivePlanet {
    surface: SurfaceId,
    observation: Observation,
}

impl SolarApp {
    fn surfaces(&self) -> [Option<SurfaceId>; 3] {
        self.dockspace.with_view(|view| {
            PLANETS
                .each_ref()
                .map(|planet| view.item(planet.item).map(|item| item.surface()))
        })
    }

    fn live_planets(&self) -> [Option<LivePlanet>; 3] {
        let surfaces = self.surfaces();
        self.dockspace.with_panes(|panes| {
            std::array::from_fn(|planet| {
                let surface = surfaces[planet].filter(|surface| *surface != ROOT_SURFACE)?;
                Some(LivePlanet {
                    surface,
                    observation: panes.observations[planet]?,
                })
            })
        })
    }

    fn launch_returned(&mut self) {
        let surfaces = self.surfaces();
        for (planet, surface) in surfaces.into_iter().enumerate() {
            if surface == Some(ROOT_SURFACE) && !self.queue.contains(&planet) {
                self.queue.push_back(planet);
            }
        }
        if !self.queue.is_empty() {
            self.status = "Launching returned planets…".into();
        }
    }

    fn cancel_queued_launches(&mut self) {
        self.queue.clear();
        self.status = "Queued launches cancelled; use Launch returned planets to retry".into();
    }

    fn set_paused(&self, paused: bool) {
        self.dockspace
            .with_panes_mut(|panes| panes.orbit.paused = paused);
    }

    fn finish_launch_outcome(
        &mut self,
        planet: usize,
        status: Result<NativeActionStatus, String>,
    ) -> Result<(), String> {
        self.launch = None;
        match status? {
            NativeActionStatus::Dock(DockspaceActionStatus::Requested {
                outcome:
                    DockspaceActionOutcome::NativeRootTearOffRequested {
                        target_surface,
                        items,
                        ..
                    },
                transition: _,
            }) if items == [PLANETS[planet].item] => {
                if self.smoke.is_some() {
                    eprintln!(
                        "solar-smoke: {} launch accepted for {target_surface:?}",
                        PLANETS[planet].name
                    );
                }
                self.launch = Some(Launch::AwaitingPresentation {
                    planet,
                    surface: target_surface,
                });
                Ok(())
            }
            unexpected => Err(format!("launch returned {unexpected:?}")),
        }
    }

    fn advance_launch(&mut self, geometry: GeometryAvailability) -> Result<(), String> {
        if let Some(kind) = self.dockspace.error_kind() {
            return Err(self.dockspace.with_errors(|primary, cleanup| {
                format!("native runtime stopped: {kind:?}; {primary:?}; {cleanup:?}")
            }));
        }
        if let Some(Launch::AwaitingOutcome { planet }) = self.launch {
            let Some(status) = poll_receipt(&mut self.receipt) else {
                return Ok(());
            };
            self.finish_launch_outcome(planet, status)?;
        }
        if let Some(Launch::AwaitingPresentation { planet, surface }) = self.launch {
            if self.dockspace.is_quiescent()
                && self
                    .dockspace
                    .with_view(|view| view.surface(surface).is_none())
            {
                self.launch = None;
                return Err(format!(
                    "{} launch was cancelled; its pane remains available to launch again",
                    PLANETS[planet].name
                ));
            }
            if !self.dockspace.is_surface_presented(surface) || !self.dockspace.is_quiescent() {
                return Ok(());
            }
            self.status = format!("{} is in orbit", PLANETS[planet].name);
            if self.smoke.is_some() {
                eprintln!(
                    "solar-smoke: {} presented and quiescent on {surface:?}",
                    PLANETS[planet].name
                );
            }
            self.launch = None;
        }
        if self.launch.is_none() && !self.queue.is_empty() {
            match geometry {
                GeometryAvailability::Unsupported => return Err(
                    "Orbital windows require global window positions, which Wayland does not provide. Use an X11 session or another desktop backend.".into(),
                ),
                GeometryAvailability::Waiting => {
                    self.status = "Waiting for the desktop window position; launches resume when geometry is observed, or cancel the queue to retry later".into();
                    return Ok(());
                }
                GeometryAvailability::Ready => {}
            }
        }
        if self.launch.is_some()
            || !self.dockspace.is_quiescent()
            || !self.dockspace.is_surface_presented(ROOT_SURFACE)
        {
            return Ok(());
        }
        let Some(&planet) = self.queue.front() else {
            return Ok(());
        };
        if self.surfaces()[planet] != Some(ROOT_SURFACE) {
            self.queue.pop_front();
            return Ok(());
        }
        let placement = self.dockspace.with_panes(|panes| {
            let root = panes.orbit.root?;
            let work_area = panes.orbit.work_area?;
            // Creation dimensions are a request, not an inferred child scale.
            // Once live, every movement uses that child's observed geometry.
            let size = (CHILD_SIZE * root.pixels_per_point).min(work_area.size());
            let position = panes.orbit.physical_position(planet, size)?;
            PhysicalRect::new(
                f64::from(position.x),
                f64::from(position.y),
                f64::from(size.x),
                f64::from(size.y),
            )
            .ok()
            .map(NativeWindowPlacement::new)
        });
        let Some(placement) = placement else {
            return Ok(());
        };
        self.receipt = Some(
            self.dockspace
                .request_command(NativeCommand::Move {
                    source: DockMoveSource::Item(PLANETS[planet].item),
                    target: DockMoveTarget::Native {
                        placement: Some(placement),
                    },
                })
                .map_err(|error| error.to_string())?,
        );
        self.dockspace
            .with_panes_mut(|panes| panes.observations[planet] = None);
        self.queue.pop_front();
        self.launch = Some(Launch::AwaitingOutcome { planet });
        Ok(())
    }

    fn schedule_next_frame(&mut self, context: &egui::Context, geometry: GeometryAvailability) {
        let animating = geometry == GeometryAvailability::Ready
            && self.dockspace.with_panes(|panes| {
                !panes.orbit.paused && panes.orbiting.into_iter().any(|orbiting| orbiting)
            });
        if self.animation.due(Instant::now(), animating) {
            self.dockspace
                .with_panes(|panes| panes.move_planets(context));
        }
        if let Some(delay) = self.animation.delay(Instant::now()) {
            context.request_repaint_after_for(delay, egui::ViewportId::ROOT);
        } else if self.launch.is_some() || !self.queue.is_empty() || self.smoke.is_some() {
            let delay = if geometry == GeometryAvailability::Waiting {
                Duration::from_millis(500)
            } else {
                Duration::from_millis(100)
            };
            context.request_repaint_after_for(delay, egui::ViewportId::ROOT);
        }
    }
}

fn orbit_work_area(frame: &NativeFrame<'_>) -> Option<egui::Rect> {
    let bounds = if let Some(area) = frame.monitor_work_area() {
        egui::Rect::from_min_max(
            egui::pos2(area.x() as f32, area.y() as f32),
            egui::pos2(area.max().x() as f32, area.max().y() as f32),
        )
    } else {
        let monitor = frame.window().current_monitor()?;
        let origin = monitor.position().cast::<f32>();
        let size = monitor.size().cast::<f32>();
        egui::Rect::from_min_size(
            egui::pos2(origin.x, origin.y),
            egui::vec2(size.width, size.height),
        )
    };
    bounds.is_positive().then_some(bounds)
}

impl NativeMultiviewApp for SolarApp {
    type Panes = Panes;

    fn dockspace(&self) -> &NativeDockspaceApp<Self::Panes> {
        &self.dockspace
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut NativeFrame<'_>) {
        let context = ui.ctx().clone();
        let now = Instant::now();
        let elapsed = now.duration_since(std::mem::replace(&mut self.last_frame, now));
        let root = WindowGeometry::observed(
            context.input(|input| {
                input
                    .raw
                    .viewports
                    .get(&egui::ViewportId::ROOT)
                    .and_then(|viewport| viewport.outer_rect)
            }),
            context.pixels_per_point(),
        );
        let work_area = root.and_then(|_| orbit_work_area(frame));
        let geometry = GeometryAvailability::observed(
            frame
                .window()
                .display_handle()
                .ok()
                .map(|display| display.as_raw()),
            root.filter(|_| work_area.is_some()),
        );
        let surfaces = self.surfaces();
        let launching = self.launch.is_some() || !self.queue.is_empty();
        self.dockspace.with_panes_mut(|panes| {
            panes.orbit.root = root;
            panes.orbit.work_area = work_area;
            panes.reconcile_surfaces(surfaces, &context);
            // A manually combined window stays placed instead of receiving two orbits.
            panes.orbiting = std::array::from_fn(|planet| {
                !launching
                    && surfaces[planet].is_some_and(|surface| surface != ROOT_SURFACE)
                    && surfaces
                        .iter()
                        .filter(|surface| **surface == surfaces[planet])
                        .count()
                        == 1
            });
            let pointer_down = panes.any_pointer_down(&context);
            panes.orbit.tick(elapsed, pointer_down || launching);
        });
        let mut paused = self.dockspace.with_panes(|panes| panes.orbit.paused);
        let mut launch = false;
        let mut cancel = false;
        egui::Panel::top("solar-controls").show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.strong("Solar system");
                ui.add_enabled_ui(self.smoke.is_none(), |ui| {
                    ui.checkbox(&mut paused, "Pause orbit");
                    launch = ui
                        .add_enabled(
                            self.launch.is_none()
                                && self.queue.is_empty()
                                && geometry != GeometryAvailability::Unsupported,
                            egui::Button::new("Launch returned planets"),
                        )
                        .clicked();
                    if !self.queue.is_empty() {
                        cancel = ui.button("Cancel queued launches").clicked();
                    }
                });
            });
            ui.small(&self.status);
        });
        self.set_paused(paused);
        if launch {
            self.launch_returned();
        }
        if cancel {
            self.cancel_queued_launches();
        }
        frame.show(ui);
        let surfaces = self.surfaces();
        self.dockspace
            .with_panes_mut(|panes| panes.reconcile_surfaces(surfaces, &context));
        if let Err(error) = self.advance_launch(geometry) {
            self.set_paused(true);
            self.status.clone_from(&error);
            self.queue.clear();
            if let Some(smoke) = &mut self.smoke {
                smoke.fail(&context, error);
            }
        }
        if let Some(mut smoke) = self.smoke.take() {
            smoke.advance(self, &context);
            self.smoke = Some(smoke);
        }
        self.schedule_next_frame(&context, geometry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> SolarApp {
        let mut policy = DockPolicy::default();
        policy.set_allow_native_surfaces(true);
        let session = DockspaceSession::from_layout_with_presentation_config(
            initial_layout(),
            policy,
            egui_dockspace::DockStyle::default()
                .presentation_config()
                .unwrap(),
        )
        .unwrap();
        SolarApp {
            dockspace: NativeDockspaceApp::new(
                egui::Id::unique("solar-launch-tests"),
                session,
                ROOT_SURFACE,
                Panes::default(),
                DockStyle::default(),
            )
            .unwrap(),
            queue: (0..PLANETS.len()).collect(),
            launch: None,
            receipt: None,
            last_frame: Instant::now(),
            animation: AnimationClock::default(),
            status: String::new(),
            smoke: None,
        }
    }

    #[test]
    fn first_frame_without_geometry_preserves_a_cancellable_and_retryable_launch_queue() {
        let mut app = app();
        app.advance_launch(GeometryAvailability::Waiting).unwrap();
        assert_eq!(app.queue.len(), PLANETS.len());
        assert!(
            app.status
                .starts_with("Waiting for the desktop window position")
        );
        assert!(app.launch.is_none());
        assert!(poll_receipt(&mut app.receipt).is_none());
        app.cancel_queued_launches();
        assert!(app.queue.is_empty());
        app.launch_returned();
        assert_eq!(app.queue.len(), PLANETS.len());
        app.advance_launch(GeometryAvailability::Waiting).unwrap();
        assert!(app.launch.is_none());
        assert!(poll_receipt(&mut app.receipt).is_none());
    }

    #[test]
    fn paused_idle_orbit_stops_requesting_root_frames() {
        let mut app = app();
        app.queue.clear();
        app.set_paused(true);
        let context = egui::Context::default();
        for _ in 0..3 {
            context
                .run_ui(egui::RawInput::default(), |_| {})
                .drop_without_applying_deltas();
        }
        let mut output = context.run_ui(egui::RawInput::default(), |_| {
            app.schedule_next_frame(&context, GeometryAvailability::Ready);
        });
        output.textures_delta.clear();
        assert_eq!(
            output.viewport_output[&egui::ViewportId::ROOT].repaint_delay,
            Duration::MAX,
        );
    }

    #[test]
    fn unsupported_global_placement_returns_a_specific_error_without_waiting_for_smoke_timeout() {
        let mut app = app();
        let error = app
            .advance_launch(GeometryAvailability::Unsupported)
            .unwrap_err();
        assert!(error.contains("Wayland does not provide"));
        assert!(app.launch.is_none());
        assert!(poll_receipt(&mut app.receipt).is_none());
        let result: SmokeResult = Arc::default();
        let mut smoke = smoke::Smoke::new(Arc::clone(&result));
        smoke.fail(&egui::Context::default(), error);
        assert!(
            result
                .lock()
                .unwrap()
                .as_ref()
                .unwrap()
                .as_ref()
                .unwrap_err()
                .contains("Wayland does not provide")
        );
    }

    #[test]
    fn a_failed_or_rejected_launch_outcome_releases_the_launch_for_retry() {
        for result in [
            Err("the launch failed before commit".to_owned()),
            Ok(NativeActionStatus::Dock(DockspaceActionStatus::Rejected(
                dockspace::model::DockspaceActionRejection::PresentationUnavailable {
                    surface: ROOT_SURFACE,
                },
            ))),
        ] {
            let mut app = app();
            app.queue.clear();
            app.launch = Some(Launch::AwaitingOutcome { planet: 0 });
            let error = app.finish_launch_outcome(0, result).unwrap_err();
            assert!(!error.is_empty());
            assert!(app.launch.is_none());
            assert!(app.receipt.is_none());
            app.launch_returned();
            assert_eq!(app.queue.len(), PLANETS.len());
        }
    }
}

fn poll_receipt(
    receipt: &mut Option<NativeActionReceipt>,
) -> Option<Result<NativeActionStatus, String>> {
    let result = match receipt.as_ref()?.try_recv() {
        Ok(result) => result.map_err(|error| error.to_string()),
        Err(std::sync::mpsc::TryRecvError::Empty) => return None,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
            Err("the native runtime ended before this operation completed".to_owned())
        }
    };
    *receipt = None;
    Some(result)
}
