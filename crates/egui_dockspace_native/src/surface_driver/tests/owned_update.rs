//! Real native passes keep input private through output hooks and publish once.

#![cfg(target_os = "linux")]

use crate::NativeCommand;
#[cfg(feature = "motion")]
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use dockspace::model::{
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, ItemId, RootId,
    WorkspaceVersion,
};
use dockspace::runtime::{DockspaceSession, pointer::PresentedDockspaceSurface};
use eframe::egui;
use eframe::{
    NativeHostHandler, NativeHostWake, NativeOutputPassFinalization, NativeOutputPassFinalizer,
    NativeOutputResult, NativeOutputStatus, NativeOutputToken,
};
use egui_dockspace::{DockStyle, PaneView};
use winit::platform::x11::EventLoopBuilderExtX11 as _;

use super::super::{NativeRuntimeState, NativeSurfaceUpdate};
use super::{SURFACE, service_until_wait};
use crate::NativeWindowClosePolicy;

const FIRST: ItemId = ItemId::new(1);
const SECOND: ItemId = ItemId::new(2);

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

struct CountingPanes {
    calls: Arc<AtomicUsize>,
    expected_content_top: Option<f32>,
}

impl PaneView for CountingPanes {
    fn title(&self, _item: ItemId) -> Option<egui::WidgetText> {
        Some("Owned native update".into())
    }

    fn ui(&mut self, _item: ItemId, ui: &mut egui::Ui) -> egui_dockspace::PaneResponse {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(expected) = self.expected_content_top {
            let actual = ui.max_rect().top();
            // Pane child bounds are rounded inward to egui's layout grid.
            assert!(
                (actual - expected).abs() <= egui::emath::GUI_ROUNDING,
                "each style pass must use its frozen geometry: expected {expected}, actual {actual}"
            );
        }
        ui.label("Each actual pass paints this pane exactly once.");
        egui_dockspace::PaneResponse::default()
    }
}

#[derive(Default)]
struct Probe {
    action_receipt: Option<crate::NativeActionReceipt>,
    style_change: bool,
    token: Option<NativeOutputToken>,
    version: Option<WorkspaceVersion>,
    reports_before: usize,
    callbacks_before: usize,
    passes: usize,
    hooks: usize,
    published: bool,
    rejected: Option<NativeOutputToken>,
    previous: Option<PresentedDockspaceSurface>,
    rejection_finalized: bool,
    settled_style_seen: bool,
    done: bool,
    #[cfg(feature = "motion")]
    frozen_motion: Option<dockspace::motion::MotionFrame>,
    #[cfg(feature = "motion")]
    motion_terminal_seen: bool,
}

type State = NativeRuntimeState<CountingPanes>;

struct OutputHook {
    state: Weak<Mutex<State>>,
    probe: Arc<Mutex<Probe>>,
    reports: Arc<AtomicUsize>,
}

impl egui::plugin::Plugin for OutputHook {
    fn debug_name(&self) -> &'static str {
        "Native owned update publication probe"
    }

    fn output_hook(&mut self, _context: &egui::Context, output: &mut egui::FullOutput) {
        let state = self.state.upgrade().unwrap();
        let state = lock(&state);
        let mut probe = lock(&self.probe);
        if probe.token.is_some()
            && probe.token == eframe::current_native_output_token()
            && !probe.published
        {
            assert_eq!(state.style.tab_bar_height, 28.0);
            assert_eq!(
                state
                    .coordinator
                    .session()
                    .presentation_config()
                    .tab_bar_height(),
                28.0
            );
            assert_eq!(self.reports.load(Ordering::SeqCst), probe.reports_before);
            assert_eq!(Some(state.coordinator.session().version()), probe.version);
            assert!(
                state
                    .coordinator
                    .session()
                    .view()
                    .item(FIRST)
                    .unwrap()
                    .is_active()
            );
            assert!(state.owned_update.is_some());
            probe.hooks += 1;
        }
        if probe.rejected.is_some() && probe.rejected == eframe::current_native_output_token() {
            output.shapes.clear();
            output.shapes.push(egui::epaint::ClippedShape {
                transform_after_tessellation: Default::default(),
                clip_rect: egui::Rect::EVERYTHING,
                shape: egui::Shape::rect_filled(
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0)),
                    0.0,
                    egui::Color32::RED,
                ),
            });
        }
    }
}

struct Finalizer {
    state: Weak<Mutex<State>>,
    probe: Arc<Mutex<Probe>>,
    reports: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
}

impl NativeOutputPassFinalizer for Finalizer {
    fn on_service(&self, context: &egui::Context) -> NativeHostWake {
        lock(&self.state.upgrade().unwrap())
            .service_native_events(context)
            .unwrap()
    }

    fn before_output_input(
        &self,
        context: &egui::Context,
        token: NativeOutputToken,
        has_input: bool,
    ) -> eframe::NativeOutputInputAdmission {
        lock(&self.state.upgrade().unwrap())
            .prepare_output_input(context, token, has_input)
            .unwrap()
    }

    fn finalize(&self, finalization: NativeOutputPassFinalization<'_>) -> NativeHostWake {
        let (context, token, viewport, disposition, output) = finalization.into_parts();
        assert_eq!(viewport, token.viewport_id());
        let discarded = disposition == egui::OutputPassDisposition::Repeat;
        let state = self.state.upgrade().unwrap();
        let mut state = lock(&state);
        state
            .settle_egui_pass(context, output, token, discarded)
            .unwrap();
        let mut probe = lock(&self.probe);
        if probe.token == Some(token) && !probe.published {
            assert_eq!(
                self.calls.load(Ordering::SeqCst),
                probe.callbacks_before + probe.passes
            );
            assert_eq!(
                probe.hooks, probe.passes,
                "the output hook precedes every finalizer"
            );
            if discarded {
                assert_eq!(state.style.tab_bar_height, 28.0);
                assert_eq!(
                    state
                        .coordinator
                        .session()
                        .presentation_config()
                        .tab_bar_height(),
                    28.0
                );
                assert_eq!(self.reports.load(Ordering::SeqCst), probe.reports_before);
                assert!(state.owned_update.is_some());
            } else {
                assert_eq!(probe.passes, 2);
                assert_eq!(
                    self.reports.load(Ordering::SeqCst),
                    probe.reports_before + 1
                );
                assert!(state.owned_update.is_none());
                assert!(
                    state
                        .coordinator
                        .session()
                        .view()
                        .item(if probe.style_change { FIRST } else { SECOND })
                        .unwrap()
                        .is_active()
                );
                assert!(
                    state
                        .coordinator
                        .dispatch_bridge()
                        .has_pending_output(token)
                );
                let status = probe
                    .action_receipt
                    .take()
                    .unwrap()
                    .try_recv()
                    .unwrap()
                    .unwrap();
                if probe.style_change {
                    assert_eq!(state.style.tab_bar_height, 44.0);
                    assert_eq!(
                        state
                            .coordinator
                            .session()
                            .presentation_config()
                            .tab_bar_height(),
                        44.0
                    );
                    assert_eq!(
                        status,
                        crate::NativeActionStatus::StyleChanged {
                            changed: true,
                            geometry_changed: true
                        }
                    );
                }
                probe.published = true;
                #[cfg(feature = "motion")]
                {
                    // Qualify the mailbox's animation-only continuation on a
                    // real output token, independently of its semantic action.
                    let bridge = state.coordinator.dispatch_bridge();
                    assert!(bridge.require_animation_wake_after_current(token));
                    assert!(!bridge.with_viewports(|viewports| {
                        viewports.semantic_viewport_blocked(token.viewport_id())
                    }));
                }
                return NativeHostWake::RepaintRootAfterCurrent;
            }
        }
        if probe.rejected == Some(token) && !discarded {
            assert!(
                output.shapes.is_empty(),
                "the hook's invalid red replacement must be discarded"
            );
            assert!(output.platform_output.accesskit_update.is_none());
            assert!(
                !state
                    .coordinator
                    .dispatch_bridge()
                    .has_pending_output(token)
            );
            assert_eq!(
                state.coordinator.session().presented_surface(SURFACE),
                probe.previous
            );
            probe.rejection_finalized = true;
            return NativeHostWake::RepaintRootAfterCurrent;
        }
        NativeHostWake::Wait
    }
}

struct OutputProbeHost {
    inner: Arc<dyn NativeHostHandler>,
    probe: Arc<Mutex<Probe>>,
    #[cfg(feature = "motion")]
    state: Weak<Mutex<State>>,
}

impl NativeHostHandler for OutputProbeHost {
    fn install_output_pass_finalizer(&self, finalizer: Arc<dyn NativeOutputPassFinalizer>) -> bool {
        self.inner.install_output_pass_finalizer(finalizer)
    }

    fn try_attach(&self, attachment: eframe::NativeHostAttachment) -> bool {
        self.inner.try_attach(attachment)
    }

    fn detach(&self, attachment: eframe::NativeHostAttachment) {
        self.inner.detach(attachment);
    }

    fn on_service(&self, context: &egui::Context) -> NativeHostWake {
        self.inner.on_service(context)
    }

    fn before_output_input(
        &self,
        context: &egui::Context,
        token: NativeOutputToken,
        has_input: bool,
    ) -> eframe::NativeOutputInputAdmission {
        self.inner.before_output_input(context, token, has_input)
    }

    fn on_window_event(
        &self,
        event: eframe::NativeWindowEvent<'_>,
    ) -> eframe::NativeWindowEventDisposition {
        self.inner.on_window_event(event)
    }

    fn on_device_removed(&self, removal: eframe::NativeDeviceRemoval) {
        self.inner.on_device_removed(removal);
    }

    fn on_global_focus(&self, observation: eframe::NativeGlobalFocusObservation) -> NativeHostWake {
        self.inner.on_global_focus(observation)
    }

    fn on_viewport_focus(&self, result: eframe::NativeViewportFocusResult) -> NativeHostWake {
        self.inner.on_viewport_focus(result)
    }

    fn on_viewport_pointer_passthrough(
        &self,
        result: eframe::NativeViewportPointerPassthroughResult,
    ) -> NativeHostWake {
        self.inner.on_viewport_pointer_passthrough(result)
    }

    fn on_viewport_pointer_observation(
        &self,
        result: eframe::NativeViewportPointerObservationResult,
    ) -> NativeHostWake {
        self.inner.on_viewport_pointer_observation(result)
    }

    fn on_viewport_pointer_capture(
        &self,
        result: eframe::NativeViewportPointerCaptureResult,
    ) -> NativeHostWake {
        self.inner.on_viewport_pointer_capture(result)
    }

    fn on_viewport_property_command_retired(
        &self,
        retirement: eframe::NativeViewportPropertyCommandRetirement,
    ) -> NativeHostWake {
        self.inner.on_viewport_property_command_retired(retirement)
    }

    fn on_viewport_close_cancelled(
        &self,
        request: eframe::NativeViewportCloseRequest,
    ) -> NativeHostWake {
        self.inner.on_viewport_close_cancelled(request)
    }

    fn on_output_begin(
        &self,
        token: NativeOutputToken,
        window: eframe::NativeWindowSnapshot,
        roster: Option<eframe::NativeViewportRoster<'_>>,
    ) -> eframe::NativeOutputAdmission {
        self.inner.on_output_begin(token, window, roster)
    }

    fn on_output_pass_finalized(
        &self,
        finalization: eframe::NativeOutputPassFinalization<'_>,
    ) -> NativeHostWake {
        self.inner.on_output_pass_finalized(finalization)
    }

    fn on_output(&self, terminal: NativeOutputResult) -> NativeHostWake {
        let mut probe = lock(&self.probe);
        if probe.rejected == Some(terminal.token()) {
            assert!(probe.rejection_finalized);
            assert_eq!(
                terminal.status(),
                NativeOutputStatus::NotPresented,
                "a hook-invalidated pass must keep the actual previous framebuffer"
            );
            probe.done = true;
        }
        drop(probe);
        let wake = self.inner.on_output(terminal);
        #[cfg(feature = "motion")]
        {
            let tracked = lock(&self.probe).token == Some(terminal.token());
            if tracked {
                let state = self.state.upgrade().unwrap();
                let state = lock(&state);
                assert!(
                    state
                        .coordinator
                        .dispatch_bridge()
                        .with_viewports(|viewports| {
                            viewports.semantic_viewport_blocked(terminal.token().viewport_id())
                        })
                );
                lock(&self.probe).motion_terminal_seen = true;
            }
        }
        wake
    }
}

struct DriverApp {
    state: Arc<Mutex<State>>,
    probe: Arc<Mutex<Probe>>,
    reports: Arc<AtomicUsize>,
    calls: Arc<AtomicUsize>,
    started: Instant,
    #[cfg(feature = "motion")]
    clock: Arc<AtomicU64>,
}

impl eframe::App for DriverApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        assert!(
            self.started.elapsed() < Duration::from_secs(15),
            "the native owned run must finish"
        );
        let token = eframe::current_native_output_token().unwrap();
        let mut state = lock(&self.state);
        let mut probe = lock(&self.probe);
        #[cfg(feature = "motion")]
        if probe.style_change && probe.published {
            self.clock.store(1_000, Ordering::SeqCst);
        }
        if probe.token.is_none() && state.is_surface_presented(SURFACE) {
            #[cfg(feature = "motion")]
            self.clock.store(100, Ordering::SeqCst);
            probe.action_receipt = Some(if probe.style_change {
                state
                    .request_style(DockStyle {
                        tab_bar_height: 44.0,
                        ..DockStyle::default()
                    })
                    .unwrap()
            } else {
                state
                    .request_command(NativeCommand::SelectItem { item: SECOND })
                    .unwrap()
            });
            probe.token = Some(token);
            probe.version = Some(state.coordinator.session().version());
            probe.reports_before = self.reports.load(Ordering::SeqCst);
            probe.callbacks_before = self.calls.load(Ordering::SeqCst);
        }
        let surface_top = ui.available_rect_before_wrap().top();
        state.panes.expected_content_top =
            (probe.style_change && probe.token == Some(token)).then(|| {
                // At the frozen transition start, motion keeps the old bar.
                // A terminal style commit does not imply settled geometry.
                let height = if cfg!(feature = "motion") { 28.0 } else { 44.0 };
                surface_top + height
            });
        let update = state.update_surface(ui, SURFACE).unwrap();
        if probe.token == Some(token) && !probe.published {
            #[cfg(feature = "motion")]
            {
                // Inspect the actual driver's suspended candidate without
                // replacing it. A second-pass set_motion would expose 173 ms.
                let owned = state.owned_update.take().unwrap();
                let mut host = state.coordinator.resume_host_update(owned.host).unwrap();
                let frozen = host
                    .frame
                    .paint_plan(SURFACE)
                    .unwrap()
                    .unwrap()
                    .motion_frame()
                    .unwrap();
                state.owned_update = Some(super::super::NativeOwnedUpdate {
                    host: host.suspend(),
                    run: owned.run,
                    publication: owned.publication,
                });
                assert_eq!(frozen.now, Duration::from_millis(100));
                if let Some(first) = probe.frozen_motion {
                    assert_eq!(first, frozen);
                } else {
                    probe.frozen_motion = Some(frozen);
                }
            }
            assert_eq!(state.style.tab_bar_height, 28.0);
            assert_eq!(
                state
                    .coordinator
                    .session()
                    .presentation_config()
                    .tab_bar_height(),
                28.0
            );
            assert_eq!(update, NativeSurfaceUpdate::Semantic);
            probe.passes += 1;
            assert_eq!(Some(state.coordinator.session().version()), probe.version);
            assert_eq!(self.reports.load(Ordering::SeqCst), probe.reports_before);
            assert!(
                state
                    .coordinator
                    .session()
                    .view()
                    .item(FIRST)
                    .unwrap()
                    .is_active()
            );
            assert_eq!(
                state.service_native_events(ui.ctx()).unwrap(),
                NativeHostWake::ServiceAfterCurrent
            );
            assert!(state.owned_update.is_some());
            if probe.passes == 1 {
                #[cfg(feature = "motion")]
                self.clock.store(173, Ordering::SeqCst);
                ui.ctx()
                    .request_discard("exercise the same native candidate across actual passes");
            }
        }
        if probe.published
            && probe.rejected.is_none()
            && update == NativeSurfaceUpdate::Semantic
            && state.is_surface_presented(SURFACE)
        {
            if probe.style_change {
                // Observe a fresh core candidate after advancing the clock;
                // the original output remains private through both passes.
                let owned = state.owned_update.take().unwrap();
                let mut host = state.coordinator.resume_host_update(owned.host).unwrap();
                let plan = host.frame.paint_plan(SURFACE).unwrap().unwrap();
                let mut top = None;
                plan.visit_surface_program(|step| {
                    if let dockspace::runtime::paint::SurfacePaintProgramStep::Operation {
                        operation:
                            dockspace::runtime::paint::SurfacePaintProgramOperation::Pane(pane),
                        ..
                    } = step
                    {
                        assert_eq!(pane.item(), FIRST);
                        assert!(top.replace(pane.content_geometry().clip().y()).is_none());
                    }
                    Ok::<(), std::convert::Infallible>(())
                })
                .unwrap();
                assert_eq!(
                    top,
                    Some(f64::from(surface_top + 44.0)),
                    "a fresh settled candidate must use the committed bar height"
                );
                state.owned_update = Some(super::super::NativeOwnedUpdate {
                    host: host.suspend(),
                    run: owned.run,
                    publication: owned.publication,
                });
                probe.settled_style_seen = true;
            }
            probe.rejected = Some(token);
            probe.previous = state.coordinator.session().presented_surface(SURFACE);
        }
        if probe.done {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        }
        ui.ctx().request_repaint_after(Duration::from_millis(5));
    }
}

#[test]
fn real_eframe_actual_passes_publish_the_owned_update_once_after_output_hooks() {
    run_owned_update(false, false);
}

#[test]
fn real_eframe_style_publishes_with_core_geometry_after_the_terminal_pass() {
    run_owned_update(true, false);
}

#[test]
fn real_eframe_first_root_output_attaches_after_service_and_same_surface_reset() {
    run_owned_update(false, true);
}

fn run_owned_update(style_change: bool, service_before_output: bool) {
    if std::env::var_os("DISPLAY").is_none() {
        eprintln!("SKIP real native E3: DISPLAY is unavailable; run the X11 qualification gate");
        return;
    }
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(RootId::new(1), DockspaceNode::central_tabs([FIRST, SECOND])),
    )])
    .unwrap();
    let style = DockStyle {
        tab_bar_height: 28.0,
        ..DockStyle::default()
    };
    let session = DockspaceSession::from_layout_with_presentation_config(
        layout.clone(),
        dockspace::policy::DockPolicy::default(),
        style.presentation_config().unwrap(),
    )
    .unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let reports = Arc::new(AtomicUsize::new(0));
    let mut state = NativeRuntimeState::new(
        egui::Id::unique("native-owned-update-regression"),
        session,
        SURFACE,
        CountingPanes {
            calls: Arc::clone(&calls),
            expected_content_top: None,
        },
        style.clone(),
        NativeWindowClosePolicy::RetainLayout,
    )
    .unwrap();
    #[cfg(feature = "motion")]
    let clock = {
        let clock = Arc::new(AtomicU64::new(0));
        let observed = Arc::clone(&clock);
        state.coordinator = crate::coordinator::NativeCoordinator::new_with_clock(
            DockspaceSession::from_layout_with_presentation_config(
                layout,
                dockspace::policy::DockPolicy::default(),
                style.presentation_config().unwrap(),
            )
            .unwrap(),
            dockspace::runtime::native::NativeMonotonicClock::new(move || {
                Duration::from_millis(observed.load(Ordering::SeqCst))
            }),
        )
        .unwrap();
        state
            .coordinator
            .register_native_root(SURFACE, super::super::ROOT_WINDOW_TOKEN)
            .unwrap();
        clock
    };
    state.coordinator.observe_reports_for_test({
        let reports = Arc::clone(&reports);
        move |_| {
            reports.fetch_add(1, Ordering::SeqCst);
        }
    });
    if service_before_output {
        let context = egui::Context::default();
        let receipt = state
            .request_command(crate::NativeCommand::SetItemVisibility {
                item: SECOND,
                visible: false,
            })
            .unwrap();
        service_until_wait(&mut state, &context);
        assert!(receipt.try_recv().unwrap().is_ok());
        let receipt = state
            .request_layout_reset(
                DockspaceLayout::new([DockspaceSurfaceLayout::new(
                    SURFACE,
                    DockspaceRootLayout::new(
                        RootId::new(1),
                        DockspaceNode::central_tabs([FIRST, SECOND]),
                    ),
                )])
                .unwrap(),
            )
            .unwrap();
        service_until_wait(&mut state, &context);
        assert!(receipt.try_recv().unwrap().is_ok());
        assert!(
            state
                .coordinator
                .viewport_binding(egui::ViewportId::ROOT)
                .is_none()
        );
    }
    let host = state.native_host_handler();
    let state = Arc::new(Mutex::new(state));
    let probe = Arc::new(Mutex::new(Probe {
        style_change,
        ..Probe::default()
    }));
    assert!(host.install_output_pass_finalizer(Arc::new(Finalizer {
        state: Arc::downgrade(&state),
        probe: Arc::clone(&probe),
        reports: Arc::clone(&reports),
        calls: Arc::clone(&calls),
    })));
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([640.0, 480.0]),
        native_host: Some(Arc::new(OutputProbeHost {
            inner: host,
            probe: Arc::clone(&probe),
            #[cfg(feature = "motion")]
            state: Arc::downgrade(&state),
        })),
        renderer: eframe::Renderer::Glow,
        event_loop_builder: Some(Box::new(|builder| {
            builder.with_x11().with_any_thread(true);
        })),
        ..Default::default()
    };
    let completed = Arc::clone(&probe);
    eframe::run_native(
        "Native owned update regression",
        options,
        Box::new(move |creation| {
            creation.egui_ctx.options_mut(|options| {
                options.max_passes = std::num::NonZeroUsize::new(2).unwrap()
            });
            creation.egui_ctx.add_plugin(OutputHook {
                state: Arc::downgrade(&state),
                probe: Arc::clone(&probe),
                reports: Arc::clone(&reports),
            });
            Ok(Box::new(DriverApp {
                state,
                probe,
                reports,
                calls,
                started: Instant::now(),
                #[cfg(feature = "motion")]
                clock,
            }))
        }),
    )
    .unwrap();
    assert!(lock(&completed).done);
    assert_eq!(lock(&completed).settled_style_seen, style_change);
    #[cfg(feature = "motion")]
    assert!(lock(&completed).motion_terminal_seen);
}
