//! Direct winit runner for the managed native host.

use std::{collections::VecDeque, sync::Arc, time::Instant};

use dockspace::runtime::{
    PreparedPaneFocusObservation,
    native::{NativeSurfaceBinding, NativeSurfacePlacement, NativeWindowBinding},
    paint::SurfacePresentationArtifact,
    pointer::DockspaceContextMenuRequest,
};
use dockspace_winit::{MultiWindowRepaintScheduler, native::NativeWindowHost};
use egui::{Context, Id, Ui, ViewportId};
use egui_dockspace::{
    PaneView,
    winit::{AccessKitEvent, AccessKitWindowEvent, RepaintRequest, WgpuRenderer, WinitError},
};
use winit::{
    application::ApplicationHandler,
    event::{DeviceEvent, DeviceId, WindowEvent},
    event_loop::{ActiveEventLoop, EventLoop, EventLoopBuilder, EventLoopProxy},
    window::{Window, WindowAttributes, WindowId},
};

mod composition;
mod lifecycle;
mod paint;
mod provisional;

use lifecycle::ManagedWindow;

use crate::{
    NativeDockspaceApp, NativeRuntimeError, error::NativeHostProtocolError,
    receiver::NativeReceiverStore,
};

/// An application hosted by the synchronous multiview runner.
pub trait NativeMultiviewApp {
    /// Application pane data, shared by the root and managed child windows.
    type Panes: PaneView + 'static;

    /// Returns the docking runtime driven on the event-loop thread.
    fn dockspace(&self) -> &NativeDockspaceApp<Self::Panes>;

    /// Composes the root window and places its docking UI once per pass.
    fn ui(&mut self, ui: &mut Ui, frame: &mut NativeFrame<'_>) {
        frame.show(ui);
    }

    /// Observes the native renderer's disposition after the session processes its exact outputs.
    fn frame_finished(&mut self, _report: NativeFrameReport) {}
}

impl<P: PaneView + 'static> NativeMultiviewApp for NativeDockspaceApp<P> {
    type Panes = P;

    fn dockspace(&self) -> &Self {
        self
    }
}

/// Native startup options for the external root window and the shared renderer.
pub struct NativeRunOptions {
    /// Native window attributes for the external root.
    pub window: WindowAttributes,
    /// Centers the initial root window on its monitor when supported.
    pub centered: bool,
    /// Clear color underneath egui's complete output.
    pub clear_color: egui::Color32,
    /// An optional hook for platform settings before winit creates the event loop.
    pub configure_event_loop: Option<Box<ConfigureEventLoop>>,
}

type ConfigureEventLoop = dyn FnOnce(&mut EventLoopBuilder<NativeEvent>);

impl Default for NativeRunOptions {
    fn default() -> Self {
        let options = egui_dockspace::winit::NativeOptions::default();
        Self {
            window: options.window,
            centered: false,
            clear_color: options.clear_color,
            configure_event_loop: None,
        }
    }
}

/// Opaque event-loop payload used by the multiview runner.
pub struct NativeEvent(UserEvent);

enum UserEvent {
    Repaint(RepaintRequest),
    AccessKit(AccessKitEvent),
    Wake,
}

impl From<AccessKitEvent> for NativeEvent {
    fn from(event: AccessKitEvent) -> Self {
        Self(UserEvent::AccessKit(event))
    }
}

/// Root composition context for this egui pass.
pub struct NativeFrame<'a> {
    window: &'a Window,
    work_areas: &'a crate::work_area::NativeWorkAreas,
    region: Option<RootRegion>,
    duplicate: bool,
}

struct RootRegion {
    ui: Ui,
    placements: Option<Vec<NativeSurfacePlacement>>,
}

impl NativeFrame<'_> {
    /// Returns the actual OS window hosting this root egui pass.
    pub const fn window(&self) -> &Window {
        self.window
    }

    /// Returns the root window's current monitor work area in physical desktop pixels.
    ///
    /// Returns `None` if the backend cannot report an exact work area for the monitor.
    pub fn monitor_work_area(&self) -> Option<dockspace::geometry::PhysicalRect> {
        let monitor = self.window.current_monitor()?;
        self.work_areas
            .for_monitor(monitor.position(), monitor.size(), monitor.scale_factor())
    }

    /// Places the default root docking surface in the remaining UI space.
    ///
    /// The placement follows the native client area, replacing any explicit
    /// roster. While a native close is pending, the previous roster stays in use.
    pub fn show(&mut self, ui: &mut Ui) {
        self.place(ui, None);
    }

    /// Places independent docking surfaces with exact native client geometry.
    ///
    /// Coordinates are in physical client pixels. An explicit roster includes the root surface
    /// and may include other logical surfaces currently hosted by this same OS window.
    pub fn show_root_surfaces(&mut self, ui: &mut Ui, placements: &[NativeSurfacePlacement]) {
        self.place(ui, Some(placements.to_vec()));
    }

    fn place(&mut self, ui: &mut Ui, placements: Option<Vec<NativeSurfacePlacement>>) {
        self.duplicate |= self.region.is_some();
        let rect = ui.available_rect_before_wrap();
        let child = ui.new_child(
            egui::UiBuilder::new()
                .id_salt("native-dockspace-root")
                .max_rect(rect),
        );
        ui.advance_cursor_after_rect(rect);
        self.region = Some(RootRegion {
            ui: child,
            placements,
        });
    }
}

/// Identifies the physical window and outer egui run for an application output hook.
///
/// The identifier conveys no acceptance or presentation authority.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct NativeOutputKey {
    window: WindowId,
    viewport: ViewportId,
    sequence: u64,
}

/// Renderer disposition for one complete egui run on one native window.
#[derive(Clone, Copy, Debug)]
pub struct NativeFrameReport {
    /// Physical window, viewport and pass sequence for correlating application observations.
    pub output: NativeOutputKey,
    /// Result reported for the semantic surface outputs in this pass.
    pub presentation: dockspace::runtime::paint::SurfacePresentationResult,
}

impl NativeOutputKey {
    /// Returns the physical target of this output.
    pub const fn window_id(self) -> WindowId {
        self.window
    }

    /// Returns the egui viewport of this output.
    pub const fn viewport_id(self) -> ViewportId {
        self.viewport
    }

    /// Returns the event-loop-local output sequence, shared by discarded passes in one run.
    pub const fn sequence(self) -> u64 {
        self.sequence
    }
}

fn native_output_id() -> Id {
    Id::unique("egui_dockspace_native.output")
}

/// Returns output identity while the runner is painting or finalizing an egui pass.
pub fn current_native_output(context: &Context) -> Option<NativeOutputKey> {
    context.data(|data| data.get_temp(native_output_id()))
}

/// Drives one native docking session on the calling thread's winit event loop.
///
/// Configure fonts, theme and any egui plugins on `context` before calling.
/// Native children share that context and one WGPU device. The runner reports
/// each exact painted output to the session before dispatching later work.
///
/// # Errors
///
/// Returns a startup, rendering or native protocol failure from the runner.
pub fn run_native_multiview(
    mut options: NativeRunOptions,
    context: Context,
    app: &mut impl NativeMultiviewApp,
) -> Result<(), NativeRuntimeError> {
    let mut builder = EventLoop::with_user_event();
    if let Some(configure) = options.configure_event_loop.take() {
        configure(&mut builder);
    }
    let event_loop = builder.build().map_err(WinitError::from)?;
    let mut runner = NativeDockspaceRunner::new(options, context, app, event_loop.create_proxy())?;
    event_loop.run_app(&mut runner).map_err(WinitError::from)?;
    runner.result()
}

/// Drives a fresh application on an existing desktop event loop.
///
/// Use a new application and context for each run. Configure the existing event
/// loop when building it. This entry point uses winit's desktop run-on-demand extension.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
pub fn run_native_multiview_on(
    event_loop: &mut EventLoop<NativeEvent>,
    options: NativeRunOptions,
    context: Context,
    app: &mut impl NativeMultiviewApp,
) -> Result<(), NativeRuntimeError> {
    use winit::platform::run_on_demand::EventLoopExtRunOnDemand as _;

    let mut runner = NativeDockspaceRunner::new(options, context, app, event_loop.create_proxy())?;
    event_loop
        .run_app_on_demand(&mut runner)
        .map_err(WinitError::from)?;
    runner.result()
}

impl<'a, A: NativeMultiviewApp> NativeDockspaceRunner<'a, A> {
    fn new(
        options: NativeRunOptions,
        context: Context,
        app: &'a mut A,
        proxy: EventLoopProxy<NativeEvent>,
    ) -> Result<Self, NativeRuntimeError> {
        if app.dockspace().state.borrow().root_context.is_some() {
            return Err(NativeHostProtocolError::AlreadyAttached.into());
        }
        let repaint_proxy = proxy.clone();
        context.set_embed_viewports(false);
        context.set_request_repaint_callback(move |request| {
            if let Some(request) = RepaintRequest::new(request, Instant::now()) {
                let _ = repaint_proxy.send_event(NativeEvent(UserEvent::Repaint(request)));
            }
        });
        Ok(Self {
            renderer: None,
            windows: NativeWindowHost::new(),
            app,
            options,
            context,
            proxy,
            repaint: MultiWindowRepaintScheduler::default(),
            receivers: NativeReceiverStore::default(),
            pending_input_retirements: VecDeque::new(),
            pending_placement_retirements: VecDeque::new(),
            close_decisions: Vec::new(),
            close_requests: VecDeque::new(),
            pending_focus: Vec::new(),
            local_actions: Vec::new(),
            touch_menu: None,
            root: None,
            started_at: Instant::now(),
            output_sequence: 0,
            output_window_sequence: 0,
            native_report_pending: false,
            observed_focus: dockspace::runtime::native::NativeGlobalFocus::Unknown,
            close_cancellations: 0,
            effect_results: VecDeque::new(),
            pointer: Default::default(),
            work_areas: Default::default(),
            provisional: None,
            handoff_overlays: Vec::new(),
            moving_children: Vec::new(),
        })
    }

    fn result(&self) -> Result<(), NativeRuntimeError> {
        let state = self.app.dockspace().state.borrow();
        state.error.clone().map_or(Ok(()), Err)
    }
}

struct NativeDockspaceRunner<'a, A> {
    // Drop WGPU surfaces before the last physical window owners.
    renderer: Option<WgpuRenderer>,
    windows: NativeWindowHost<ManagedWindow>,
    provisional: Option<provisional::ProvisionalWindow>,
    handoff_overlays: Vec<provisional::ProvisionalHandoff>,
    moving_children: Vec<provisional::MovingChild>,
    app: &'a mut A,
    options: NativeRunOptions,
    context: Context,
    proxy: EventLoopProxy<NativeEvent>,
    repaint: MultiWindowRepaintScheduler<WindowId>,
    receivers: NativeReceiverStore,
    pending_input_retirements: VecDeque<NativeWindowBinding>,
    pending_placement_retirements: VecDeque<NativeSurfaceBinding>,
    close_decisions: Vec<dockspace::close::CloseRequestId>,
    close_requests: VecDeque<dockspace::runtime::native::NativeSurfaceCloseRequest>,
    pending_focus: Vec<(
        NativeSurfaceBinding,
        SurfacePresentationArtifact,
        PreparedPaneFocusObservation,
    )>,
    local_actions: Vec<(
        NativeSurfaceBinding,
        egui_dockspace::native_support::DeferredEguiSurfaceAction,
        Option<Id>,
    )>,
    touch_menu: Option<(NativeSurfaceBinding, DockspaceContextMenuRequest)>,
    root: Option<WindowId>,
    started_at: Instant,
    output_sequence: u64,
    output_window_sequence: u64,
    native_report_pending: bool,
    observed_focus: dockspace::runtime::native::NativeGlobalFocus,
    close_cancellations: usize,
    effect_results: VecDeque<dockspace::runtime::native::NativeEffectResult>,
    pointer: crate::pointer_event::NativePointerState,
    work_areas: crate::work_area::NativeWorkAreas,
}

impl<A: NativeMultiviewApp> NativeDockspaceRunner<'_, A> {
    fn is_stopping(&self) -> bool {
        self.app.dockspace().state.borrow().stopping
    }

    fn request_redraw(&mut self, id: WindowId) {
        self.repaint.for_window(id).request(Instant::now());
    }

    fn redraw_root(&mut self) {
        if let Some(id) = self.root {
            self.request_redraw(id);
        }
    }

    fn binding_for_viewport(&self, id: ViewportId) -> Option<NativeWindowBinding> {
        self.windows
            .windows()
            .iter()
            .find_map(|(binding, _, state)| {
                (state.integration.viewport_id() == id).then_some(binding)
            })
    }

    fn window_for_viewport(&self, viewport: ViewportId) -> Option<WindowId> {
        if let Some(window) = self
            .provisional
            .as_ref()
            .filter(|window| window.wants_visible && window.integration.viewport_id() == viewport)
        {
            return Some(window.window.id());
        }
        let binding = self.binding_for_viewport(viewport)?;
        Some(self.windows.windows().get(binding)?.window.id())
    }

    fn fail(&mut self, event_loop: &ActiveEventLoop, error: NativeRuntimeError) {
        let mut state = self.app.dockspace().state.borrow_mut();
        let kind = error.kind();
        if state.error.is_some() {
            state.cleanup_errors.push(error);
            event_loop.exit();
        } else {
            state.error = Some(error);
            state.begin_shutdown(kind);
            if self.root.is_none() {
                state.drained = true;
                state.application_actions.finish_shutdown_exhausted();
                event_loop.exit();
            } else {
                let _ = self.proxy.send_event(NativeEvent(UserEvent::Wake));
            }
        }
        drop(state);
        self.retire_drag_visuals();
    }

    fn finish(&mut self, event_loop: &ActiveEventLoop, result: Result<(), NativeRuntimeError>) {
        if let Err(error) = result {
            self.fail(event_loop, error);
        } else if !event_loop.exiting() {
            self.schedule(event_loop);
        }
    }

    fn schedule(&mut self, event_loop: &ActiveEventLoop) {
        let due = if self.is_stopping() {
            Vec::new()
        } else {
            self.repaint.take_due(Instant::now()).collect()
        };
        for id in due {
            if self.is_stopping() || event_loop.exiting() {
                break;
            }
            if let Some(window) = self
                .provisional
                .as_ref()
                .filter(|window| window.window.id() == id)
            {
                if window.wants_visible {
                    if window.visible {
                        window.window.request_redraw();
                    } else {
                        self.draw_provisional(event_loop);
                    }
                }
                continue;
            }
            let Some(window) = self
                .windows
                .windows()
                .binding(id)
                .and_then(|binding| self.windows.windows().get(binding))
                .map(|record| Arc::clone(&record.window))
            else {
                continue;
            };
            if window.is_visible() == Some(false)
                || (cfg!(target_os = "windows") && window.is_minimized() == Some(true))
            {
                // Hidden windows may never emit RedrawRequested. They still own commands and UI.
                if let Err(error) = self.draw(event_loop, id) {
                    self.fail(event_loop, error);
                    return;
                }
            } else {
                window.request_redraw();
            }
        }
        if event_loop.exiting() {
            return;
        }
        let deadline = if self.is_stopping() {
            None
        } else {
            [
                self.repaint.deadline(),
                self.pointer_deadline(),
                self.windows.initial_placement_retry_deadline(),
                self.moving_child_restore_deadline(),
            ]
            .into_iter()
            .flatten()
            .min()
        };
        event_loop.set_control_flow(deadline.map_or(
            winit::event_loop::ControlFlow::Wait,
            winit::event_loop::ControlFlow::WaitUntil,
        ));
    }
}

impl<A: NativeMultiviewApp> ApplicationHandler<NativeEvent> for NativeDockspaceRunner<'_, A> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let result = self
            .open_root(event_loop)
            .and_then(|()| self.advance(event_loop));
        self.finish(event_loop, result);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if !event_loop.exiting() {
            let result = self.process_window_event(event_loop, id, event);
            self.finish(event_loop, result);
        }
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, device: DeviceId, event: DeviceEvent) {
        if !event_loop.exiting() && matches!(event, DeviceEvent::Removed) {
            let result = self
                .remove_pointer_device(device)
                .and_then(|()| self.advance(event_loop));
            self.finish(event_loop, result);
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: NativeEvent) {
        if event_loop.exiting() {
            return;
        }
        let stopping = self.is_stopping();
        match event.0 {
            UserEvent::Repaint(request) if !stopping && request.is_current(&self.context) => {
                if let Some(id) = self.window_for_viewport(request.viewport_id()) {
                    self.repaint.for_window(id).request(request.deadline());
                }
            }
            UserEvent::AccessKit(event)
                if !stopping
                    || matches!(
                        event.window_event,
                        AccessKitWindowEvent::AccessibilityDeactivated
                    ) =>
            {
                if let Some(window) = self
                    .provisional
                    .as_mut()
                    .filter(|window| window.window.id() == event.window_id)
                {
                    // The adapter for an adoptable window already exists, but semantic
                    // accessibility actions begin only once the window is managed.
                    if !matches!(event.window_event, AccessKitWindowEvent::ActionRequested(_))
                        && window
                            .integration
                            .on_accesskit_event(&window.window, &event)
                            .repaint
                        && window.wants_visible
                    {
                        self.request_redraw(event.window_id);
                    }
                } else if let Some(binding) = self.windows.windows().binding(event.window_id)
                    && let Some(state) = self.windows.window_mut(binding)
                    && state
                        .integration
                        .on_accesskit_event(&state.window, &event)
                        .repaint
                {
                    self.request_redraw(event.window_id);
                }
            }
            UserEvent::Wake | UserEvent::Repaint(_) | UserEvent::AccessKit(_) => {}
        }
        self.schedule(event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if !event_loop.exiting() {
            let result = self
                .service_initial_placements()
                .and_then(|()| self.advance(event_loop))
                .and_then(|()| {
                    if event_loop.exiting() {
                        return Ok(());
                    }
                    self.sample_pointer(event_loop)?;
                    self.advance(event_loop)
                });
            self.finish(event_loop, result);
        }
    }
}
