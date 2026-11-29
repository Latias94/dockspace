//! Physical resources and OS observations, separate from the docking workspace.

use std::{num::NonZeroU32, rc::Rc};

use dockspace::{
    close::CloseDecision,
    geometry::{PhysicalRect, ScaleFactor},
    runtime::{
        DockspaceSession, HostFrameReport,
        close::{DockspaceClosePhase, DockspaceClosePlan},
        native::{
            NativeCloseDisposition, NativeCloseEffectAcknowledgement, NativeCloseState,
            NativeCreateEffectAcknowledgement, NativeCreateReadiness, NativeDispatchFailure,
            NativeEffectAcknowledgement, NativeEffectOperation, NativeSurfaceCloseAction,
            NativeSurfaceRole, NativeUnsupportedReason, NativeWindowBinding, NativeWindowFacts,
            NativeWindowPresentationState, NativeWorkAreaRoster,
        },
    },
};
use dockspace_winit::{
    backend::{
        dpi::PhysicalSize,
        event_loop::{ActiveEventLoop, OwnedDisplayHandle},
        window::{Window, WindowId},
    },
    native::{NativeWindowHost, observe_window, window_attributes},
};

use super::{AppResult, workspace};

pub(super) struct WindowState {
    // Drop renderer resources before releasing the final native window owner.
    pub surface: Option<softbuffer::Surface<OwnedDisplayHandle, Rc<Window>>>,
    pub window: Rc<Window>,
    prepared_size: Option<PhysicalSize<u32>>,
    create: Option<NativeCreateEffectAcknowledgement>,
    child: bool,
    failure: Option<String>,
}

impl WindowState {
    pub fn new(event_loop: &ActiveEventLoop, window: Window, child: bool) -> Self {
        let window = Rc::new(window);
        let renderer = softbuffer::Context::new(event_loop.owned_display_handle())
            .and_then(|context| softbuffer::Surface::new(&context, Rc::clone(&window)));
        let (surface, failure) = match renderer {
            Ok(surface) => (Some(surface), None),
            Err(error) => (None, Some(error.to_string())),
        };
        let mut state = Self {
            surface,
            window,
            prepared_size: None,
            create: None,
            child,
            failure,
        };
        state.prepare();
        state
    }

    pub fn prepare(&mut self) {
        let size = self.window.inner_size();
        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let (Some(width), Some(height)) =
            (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
        else {
            self.prepared_size = None;
            return;
        };
        if self.prepared_size != Some(size) {
            self.prepared_size = None;
            match surface.resize(width, height) {
                Ok(()) => self.prepared_size = Some(size),
                Err(error) => {
                    self.failure = Some(error.to_string());
                    self.surface = None;
                }
            }
        }
    }

    pub fn preparation_failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn window_for_initial_placement(&self) -> Option<&Window> {
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        if self.window.is_minimized() == Some(true) {
            return None;
        }
        self.failure.is_none().then_some(self.window.as_ref())
    }

    fn facts(&mut self, placement_pending: bool) -> AppResult<NativeWindowFacts> {
        self.prepare();
        let mut facts =
            observe_window(&self.window, ScaleFactor::new(self.window.scale_factor())?)?;
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            // On X11 the window manager reports minimization independently of mapping.
            facts = match (self.window.is_visible(), self.window.is_minimized()) {
                (_, Some(true)) => {
                    facts.with_presentation(NativeWindowPresentationState::Minimized)
                }
                (Some(true), Some(false)) => {
                    facts.with_presentation(NativeWindowPresentationState::Visible)
                }
                _ => facts,
            };
        }
        if self.child {
            facts = facts.with_create_readiness(
                if self.failure.is_some() {
                    NativeCreateReadiness::Failed
                } else if !placement_pending
                    && self.prepared_size.is_some()
                    && facts.observed_presentation() == Some(NativeWindowPresentationState::Visible)
                {
                    NativeCreateReadiness::Prepared
                } else {
                    NativeCreateReadiness::Created
                },
                self.create,
            );
        }
        Ok(facts)
    }
}

pub(super) struct Host {
    pub native: NativeWindowHost<WindowState>,
    close_action: NativeSurfaceCloseAction,
    close_plans: Vec<DockspaceClosePlan>,
    pub creations: usize,
    pub destructions: usize,
    pub fail_next_preparation: bool,
}

impl Host {
    pub fn new() -> Self {
        Self {
            native: NativeWindowHost::new(),
            close_action: NativeSurfaceCloseAction::RecoverPresentation,
            close_plans: Vec::new(),
            creations: 0,
            destructions: 0,
            fail_next_preparation: false,
        }
    }

    pub fn accept(
        &mut self,
        session: &mut DockspaceSession,
        mut report: HostFrameReport,
    ) -> AppResult<()> {
        let (digest, retired_placements) = self.native.accept_report(&mut report)?;
        // The example settles every paint output synchronously before accepting reports.
        for retired in retired_placements {
            session.report_native_binding_quiescence(retired)?;
        }
        for plan in digest.close_plans() {
            if self.close_action == NativeSurfaceCloseAction::RetainLayout
                && plan.phase() == DockspaceClosePhase::AwaitingDecision
            {
                self.close_plans.push(plan.clone());
            }
        }
        for close in digest.close_requests() {
            if close.binding().surface() != workspace::MAIN {
                session.request_native_surface_close(*close, self.close_action)?;
            }
        }
        for (binding, _) in digest.dirty_windows(session, self.native.windows()) {
            if let Some(state) = self.native.windows().get(binding) {
                state.window.request_redraw();
            }
        }
        Ok(())
    }

    /// Commits observations and drains destroyed routes, including bounded ingress retries.
    pub fn settle_observations(&mut self, session: &mut DockspaceSession) -> AppResult<()> {
        loop {
            if self.native.observe(
                session,
                NativeWorkAreaRoster::Unknown,
                |_, state, pending| state.facts(pending),
            )? {
                for (_, _, state) in self.native.iter_mut() {
                    state.create = None;
                }
            }
            let report = workspace::idle(session)?;
            self.accept(session, report)?;
            self.native.drain_retirements(session)?;
            if !session.has_pending_native_input() {
                return Ok(());
            }
        }
    }

    pub fn dispatch(
        &mut self,
        event_loop: &ActiveEventLoop,
        session: &mut DockspaceSession,
    ) -> AppResult<()> {
        if !self.close_plans.is_empty() {
            let mut frame = session.begin_native_host_frame(|_| {
                dockspace::runtime::native::NativeReceiverAnswer::Unknown
            })?;
            // This example has no editable pane data. A real application asks
            // its document owners or saves before resolving these exact tokens.
            for plan in &self.close_plans {
                for item in plan.items() {
                    frame.resolve_close(plan.request(), item.token(), CloseDecision::Allow)?;
                }
            }
            let report = frame.commit()?;
            self.close_plans.clear();
            self.accept(session, report)?;
        }
        while let Some(request) = self.native.take_next_effect() {
            let operation = request.operation().clone();
            match operation {
                NativeEffectOperation::CreateWindow {
                    binding,
                    placement,
                    role,
                    ..
                }
                | NativeEffectOperation::RequestReplacement {
                    binding,
                    placement,
                    role,
                } => {
                    let attributes = window_attributes(
                        Window::default_attributes()
                            .with_title("Dockspace | Inspector | D: dock back | close: recover"),
                        placement,
                    )?;
                    let dispatch = request.begin_dispatch();
                    let window = match event_loop.create_window(attributes) {
                        Ok(window) => window,
                        Err(error) => {
                            session.report_native_effect_result(
                                dispatch.not_applied(NativeDispatchFailure::AdapterRejected),
                            )?;
                            return Err(error.into());
                        }
                    };
                    let id = window.id();
                    // Keep the successfully created window owned even if later
                    // renderer preparation fails, so compensation can destroy it.
                    let mut state =
                        WindowState::new(event_loop, window, role == NativeSurfaceRole::Child);
                    // X11 decorations and client size can change during mapping.
                    // Process initial window events before compensating their extents.
                    if std::mem::take(&mut self.fail_next_preparation) {
                        state.surface = None;
                        state.prepared_size = None;
                        state.failure =
                            Some("smoke: renderer preparation deliberately failed".into());
                    }
                    let Some(NativeEffectAcknowledgement::Create(ack)) = dispatch.accepted() else {
                        return Err(
                            "create dispatch did not return its readiness capability".into()
                        );
                    };
                    state.create = Some(ack);
                    state.window.request_redraw();
                    self.native
                        .insert(binding, id, state, Some(placement))
                        .map_err(|(error, _)| error)?;
                    self.creations += 1;
                }
                NativeEffectOperation::ReleaseChild { binding }
                | NativeEffectOperation::CompensatingClose { binding } => {
                    let dispatch = request.begin_dispatch();
                    let Some(NativeEffectAcknowledgement::Close(ack)) = dispatch.accepted() else {
                        return Err(
                            "close dispatch did not return its destruction capability".into()
                        );
                    };
                    self.retire(session, binding.window(), Some(ack))?;
                }
                NativeEffectOperation::ResolveNativeClose {
                    close,
                    resolution: NativeCloseDisposition::Accept,
                } => {
                    let dispatch = request.begin_dispatch();
                    let Some(NativeEffectAcknowledgement::Close(ack)) = dispatch.accepted() else {
                        return Err("accepted native close has no destruction capability".into());
                    };
                    self.retire(session, close.binding().window(), Some(ack))?;
                }
                NativeEffectOperation::ResolveNativeClose {
                    close,
                    resolution: NativeCloseDisposition::Cancel,
                } => {
                    let acknowledgement = request.begin_dispatch().accepted();
                    let Some(NativeEffectAcknowledgement::Close(ack)) = acknowledgement else {
                        return Err("cancelled native close has no observation capability".into());
                    };
                    session.publish_native_close(
                        close.binding(),
                        NativeCloseState::Clear,
                        Some(ack),
                    )?;
                }
                NativeEffectOperation::CancelRootClose { binding } => {
                    let Some(NativeEffectAcknowledgement::Close(ack)) =
                        request.begin_dispatch().accepted()
                    else {
                        return Err("root close cancellation has no observation capability".into());
                    };
                    session.publish_native_close(binding, NativeCloseState::Clear, Some(ack))?;
                }
                NativeEffectOperation::RetainChild { .. } => {
                    let _ = request.begin_dispatch().accepted();
                }
                NativeEffectOperation::RequestFocus { binding } => {
                    if let Some(state) = self.native.windows().get(binding) {
                        let dispatch = request.begin_dispatch();
                        state.window.focus_window();
                        let _ = dispatch.accepted();
                    } else {
                        session.report_native_effect_result(
                            request.not_applied(NativeDispatchFailure::WindowUnavailable),
                        )?;
                    }
                }
                _ => {
                    session.report_native_effect_result(
                        request.unsupported(NativeUnsupportedReason::BackendUnsupported),
                    )?;
                }
            }
        }
        Ok(())
    }

    pub fn retire(
        &mut self,
        session: &DockspaceSession,
        binding: NativeWindowBinding,
        close: Option<NativeCloseEffectAcknowledgement>,
    ) -> AppResult<()> {
        let state = self
            .native
            .retire_window(session, binding, close)
            .ok_or("retiring window resources are missing")?;
        // All outputs in this synchronous example are already settled before retiring.
        self.native.mark_outputs_retired(binding);
        // No window clones or deferred renderer work survive this point. This
        // is a close command; only the later Destroyed event proves destruction.
        drop(state);
        Ok(())
    }

    pub fn destroyed(&mut self, id: WindowId) -> bool {
        let Some(binding) = self.native.record_destroyed(id) else {
            return false;
        };
        self.native.mark_callbacks_sealed(binding);
        self.destructions += 1;
        true
    }

    pub fn idle(&self) -> bool {
        !self.native.has_retiring_windows() && !self.has_work()
    }

    pub fn has_work(&self) -> bool {
        self.native.has_pending_effects() || !self.close_plans.is_empty()
    }

    pub fn begin_shutdown(&mut self) {
        // Shutdown preserves layout independently of a recovery window's
        // visibility and its ability to accept another presentation.
        self.close_action = NativeSurfaceCloseAction::RetainLayout;
    }

    pub fn root_unavailable_for_recovery(&self) -> bool {
        self.native
            .windows()
            .iter()
            .filter(|(_, _, state)| !state.child)
            .any(|(_, _, state)| {
                #[cfg(target_os = "macos")]
                {
                    state.window.is_visible() == Some(false)
                }
                #[cfg(not(target_os = "macos"))]
                {
                    state.window.is_minimized() == Some(true)
                }
            })
    }

    pub fn child(&self) -> Option<NativeWindowBinding> {
        self.native
            .windows()
            .iter()
            .find_map(|(binding, _, state)| state.child.then_some(binding))
    }

    pub fn child_placement(&self) -> AppResult<PhysicalRect> {
        let (_, _, root) = self
            .native
            .windows()
            .iter()
            .find(|(_, _, state)| !state.child)
            .ok_or("main window is missing")?;
        let window = &root.window;
        let origin = window.outer_position()?;
        let scale = window.scale_factor();
        Ok(PhysicalRect::new(
            f64::from(origin.x) + 120.0 * scale,
            f64::from(origin.y) + 100.0 * scale,
            420.0 * scale,
            300.0 * scale,
        )?)
    }
}
