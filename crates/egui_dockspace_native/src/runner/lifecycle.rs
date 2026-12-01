//! Native resource ownership, observed facts, and direct effect dispatch.

use dockspace::{
    close::{CloseDecision, CloseItemDecisionState, DeferredCloseDecision},
    geometry::{PhysicalRect, ScaleFactor},
    runtime::{
        DockspaceSession, HostFrameReport, HostInputOutcome,
        close::DockspaceClosePhase,
        native::{
            HostWindowToken, NativeCloseDisposition, NativeCloseEffectAcknowledgement,
            NativeCloseState, NativeCreateEffectAcknowledgement, NativeCreateReadiness,
            NativeDispatchFailure, NativeEffectAcknowledgement, NativeEffectOperation,
            NativeEffectRequest, NativeEffectResult, NativeGlobalFocus, NativeLocalReadiness,
            NativeSurfaceBinding, NativeSurfaceRole, NativeUnsupportedReason, NativeWindowBinding,
            NativeWindowFacts, NativeWindowInputState, NativeWindowPresentationState,
        },
        pointer::DockspaceTouchEvent,
    },
};
use dockspace_winit::{
    MouseInput,
    native::{WindowPlacementError, observe_window, request_outer_bounds, window_attributes},
};
use egui::ViewportInfo;
use egui_dockspace::winit::{WgpuRendererOptions, WinitIntegration};
use winit::event_loop::ControlFlow;

use super::*;
use crate::{
    NativeChildWindowOptions, NativePendingWork, NativeWaitReason,
    capabilities::capabilities_for_event_loop, pointer_event::NativePointerContext,
};

pub(super) struct ManagedWindow {
    pub(super) window: Arc<Window>,
    pub(super) integration: WinitIntegration,
    pub(super) last_viewport: ViewportInfo,
    pub(super) commands: Vec<egui::ViewportCommand>,
    mouse: MouseInput,
    role: NativeSurfaceRole,
    pub(super) prepared: bool,
    create: Option<NativeCreateEffectAcknowledgement>,
    input: NativeWindowInputState,
    input_ack: Option<dockspace::runtime::native::NativeInputEffectAcknowledgement>,
    close: NativeCloseState,
    close_pending: bool,
    close_ack: Option<NativeCloseEffectAcknowledgement>,
    options: NativeChildWindowOptions,
    title: String,
    adopted: bool,
}

impl ManagedWindow {
    fn new(
        window: Arc<Window>,
        integration: WinitIntegration,
        role: NativeSurfaceRole,
        prepared: bool,
    ) -> Self {
        Self {
            window,
            integration,
            last_viewport: ViewportInfo::default(),
            commands: Vec::new(),
            mouse: MouseInput::default(),
            role,
            prepared,
            create: None,
            input: NativeWindowInputState::ReceivesInput,
            input_ack: None,
            close: NativeCloseState::Clear,
            close_pending: false,
            close_ack: None,
            options: NativeChildWindowOptions::default(),
            title: String::new(),
            adopted: false,
        }
    }

    fn facts(&self, placement_pending: bool) -> Result<NativeWindowFacts, NativeRuntimeError> {
        let scale =
            self.window.scale_factor() * f64::from(self.integration.context().zoom_factor());
        let scale =
            ScaleFactor::new(scale).map_err(|_| NativeHostProtocolError::InvalidWindowSnapshot)?;
        let mut facts = observe_window(&self.window, scale)
            .map_err(|_| NativeHostProtocolError::InvalidWindowSnapshot)?;
        let drawable = self.window.inner_size();
        let usable = self.prepared && drawable.width > 0 && drawable.height > 0;
        facts = facts
            .with_input(self.input, self.input_ack)
            .with_close(self.close, self.close_ack)
            .with_local_readiness(if usable {
                NativeLocalReadiness::Ready
            } else {
                NativeLocalReadiness::Unavailable
            });
        if self.create.is_some() || self.role == NativeSurfaceRole::Child {
            let readiness = if !self.prepared {
                NativeCreateReadiness::Failed
            } else if usable
                && !placement_pending
                && facts.observed_presentation() == Some(NativeWindowPresentationState::Visible)
            {
                NativeCreateReadiness::Prepared
            } else {
                NativeCreateReadiness::Created
            };
            facts = facts.with_create_readiness(readiness, self.create);
        }
        Ok(facts)
    }
}

impl<A: NativeMultiviewApp> NativeDockspaceRunner<'_, A> {
    pub(super) fn open_root(
        &mut self,
        event_loop: &ActiveEventLoop,
    ) -> Result<(), NativeRuntimeError> {
        if self.root.is_some() {
            return Ok(());
        }
        let attrs = self.options.window.clone();
        let window = Arc::new(
            event_loop
                .create_window(attrs.clone().with_visible(false))
                .map_err(WinitError::from)?,
        );
        if self.options.centered
            && let Some(monitor) = window
                .current_monitor()
                .or_else(|| event_loop.primary_monitor())
        {
            let origin = monitor.position();
            let extent = monitor.size();
            let size = window.outer_size();
            let offset = |extent: u32, size: u32| {
                i32::try_from(extent.saturating_sub(size) / 2).unwrap_or(i32::MAX)
            };
            window.set_outer_position(winit::dpi::PhysicalPosition::new(
                origin.x.saturating_add(offset(extent.width, size.width)),
                origin.y.saturating_add(offset(extent.height, size.height)),
            ));
        }
        let proxy = self.proxy.clone();
        let mut renderer_options = WgpuRendererOptions::new(event_loop.owned_display_handle());
        renderer_options.clear_color = self.options.clear_color;
        self.renderer = Some(pollster::block_on(WgpuRenderer::new(
            Arc::clone(&window),
            renderer_options.with_device_lost_callback(move |_| {
                let _ = proxy.send_event(NativeEvent(UserEvent::Wake));
            }),
        ))?);
        let root_surface = self.app.dockspace().root_surface();
        let mut report = {
            let mut state = self.app.dockspace().state.borrow_mut();
            state
                .session
                .configure_managed_native_capabilities(capabilities_for_event_loop(event_loop))?;
            state
                .session
                .register_native_root(root_surface, HostWindowToken::new(1))?;
            state
                .session
                .begin_native_host_frame(|query| self.receivers.resolve(query))?
                .commit()?
        };
        let binding = report
            .native_bindings()
            .iter()
            .copied()
            .find(|binding| binding.surface() == root_surface)
            .ok_or(NativeHostProtocolError::RootRegistrationRejected(
                root_surface,
            ))?;
        let state = self.managed_window(
            event_loop,
            window,
            ViewportId::ROOT,
            NativeSurfaceRole::Root,
            true,
        );
        let id = state.window.id();
        self.windows
            .insert(binding, id, state, None)
            .map_err(|(error, _)| NativeRuntimeError::native("register root window", error))?;
        {
            let mut state = self.app.dockspace().state.borrow_mut();
            state.root_context = Some(self.context.clone());
        }
        self.root = Some(id);
        let state = self
            .windows
            .windows()
            .get(binding)
            .expect("registered root");
        if attrs.visible && !self.is_stopping() {
            if attrs.active {
                state.window.set_visible(true);
                state.window.focus_window();
            } else {
                show_without_activation(&state.window);
            }
        }
        self.accept_report(&mut report)?;
        self.request_redraw(id);
        Ok(())
    }

    fn managed_window(
        &self,
        event_loop: &ActiveEventLoop,
        window: Arc<Window>,
        viewport: ViewportId,
        role: NativeSurfaceRole,
        prepared: bool,
    ) -> ManagedWindow {
        let integration = self.window_integration(event_loop, &window, viewport, true);
        ManagedWindow::new(window, integration, role, prepared)
    }

    pub(super) fn window_integration(
        &self,
        event_loop: &ActiveEventLoop,
        window: &Window,
        viewport: ViewportId,
        accessible: bool,
    ) -> WinitIntegration {
        let mut integration =
            WinitIntegration::new_for_viewport(self.context.clone(), viewport, window, event_loop);
        if accessible {
            integration.init_accesskit(event_loop, window, self.proxy.clone());
        }
        if let Some(renderer) = &self.renderer {
            integration.set_max_texture_side(renderer.max_texture_side());
        }
        integration
    }

    pub(super) fn process_window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        event: WindowEvent,
    ) -> Result<(), NativeRuntimeError> {
        let destroyed = matches!(event, WindowEvent::Destroyed);
        if (destroyed || !self.is_stopping())
            && self.process_provisional_event(event_loop, id, &event)
        {
            return if destroyed {
                self.advance(event_loop)
            } else {
                Ok(())
            };
        }
        if destroyed {
            if let Some(binding) = self.windows.windows().binding(id) {
                self.retire_window(binding, None);
                if self.root == Some(id) {
                    self.app
                        .dockspace()
                        .state
                        .borrow_mut()
                        .begin_shutdown(crate::NativeRuntimeErrorKind::OperationConflict);
                }
            }
            if let Some(binding) = self.windows.record_destroyed(id) {
                self.windows.mark_callbacks_sealed(binding);
            }
            return self.advance(event_loop);
        }
        let Some(binding) = self.windows.windows().binding(id) else {
            return Ok(());
        };
        if matches!(event, WindowEvent::CloseRequested) {
            self.request_close(id);
            return self.advance(event_loop);
        }
        if matches!(event, WindowEvent::RedrawRequested) {
            return self.draw(event_loop, id);
        }
        if matches!(
            event,
            WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
                | WindowEvent::Moved(_)
                | WindowEvent::Occluded(_)
                | WindowEvent::Focused(_)
        ) {
            if !self.is_stopping() {
                if let WindowEvent::Resized(size) = event
                    && let Some(renderer) = &mut self.renderer
                {
                    renderer.resize(id, size);
                }
                self.retry_initial_placement(id)?;
                self.repaint.for_window(id).resume();
                self.request_redraw(id);
            }
            self.advance(event_loop)?;
        }
        // Lifecycle work can commit the root close before this event reaches input.
        if self.is_stopping() {
            return Ok(());
        }
        let external_motion = self.external_drag_motion(binding, &event);
        let Some(record) = self.windows.window_mut(binding) else {
            return Ok(());
        };
        // Core consumes every edge. Outside motion that only moves a live native
        // preview has no source egui input or repaint work.
        let repaint = !external_motion
            && record
                .integration
                .on_window_event(&record.window, &event)
                .repaint;
        if matches!(
            event,
            WindowEvent::ModifiersChanged(_) | WindowEvent::Focused(false)
        ) {
            let _ = record.mouse.on_window_event(&event);
        }
        let modifiers = record.mouse.modifiers();
        let window = Arc::clone(&record.window);
        if repaint {
            self.request_redraw(id);
        }
        let input = {
            let mut state = self.app.dockspace().state.borrow_mut();
            let config = state.input;
            self.pointer.record_event(
                binding,
                &window,
                &event,
                modifiers,
                NativePointerContext {
                    windows: self.windows.windows(),
                    session: &mut state.session,
                    config: &config,
                    work_areas: &self.work_areas,
                    provisional: self.provisional_key(),
                    now: self.started_at.elapsed(),
                },
            )?
        };
        drop(window);
        if input {
            self.advance(event_loop)?;
        }
        Ok(())
    }

    pub(super) fn sample_pointer(
        &mut self,
        event_loop: &ActiveEventLoop,
    ) -> Result<(), NativeRuntimeError> {
        // Winit releases native capture with the source window during shutdown.
        if self.root.is_none() || self.is_stopping() {
            return Ok(());
        }
        let mut state = self.app.dockspace().state.borrow_mut();
        let config = state.input;
        self.pointer.stationary(
            event_loop,
            NativePointerContext {
                windows: self.windows.windows(),
                session: &mut state.session,
                config: &config,
                work_areas: &self.work_areas,
                provisional: self.provisional_key(),
                now: self.started_at.elapsed(),
            },
        )?;
        Ok(())
    }

    pub(super) fn pointer_deadline(&self) -> Option<Instant> {
        let state = self.app.dockspace().state.borrow();
        self.started_at
            .checked_add(self.pointer.next_deadline(&state.session)?)
    }

    pub(super) fn remove_pointer_device(
        &mut self,
        device: DeviceId,
    ) -> Result<(), NativeRuntimeError> {
        record_pointer_device_removal(
            &mut self.app.dockspace().state.borrow_mut(),
            &mut self.pointer,
            device,
        )
    }

    pub(super) fn advance(
        &mut self,
        event_loop: &ActiveEventLoop,
    ) -> Result<(), NativeRuntimeError> {
        if self.root.is_none() {
            return Ok(());
        }
        if !self.is_stopping()
            && let Some(renderer) = &self.renderer
        {
            renderer.check_device_health()?;
        }
        loop {
            self.dispatch_effects(event_loop)?;
            self.observe_windows(event_loop)?;
            if let Some(mut report) = self.service_frame()? {
                self.accept_report(&mut report)?;
            } else {
                break;
            }
        }
        self.sync_drag_visual(event_loop);
        if !self.is_stopping() {
            self.refresh_child_options();
        }
        self.refresh_pending_work();
        if self.is_stopping()
            && self.windows.windows().is_empty()
            && !self.windows.has_retiring_windows()
        {
            let mut state = self.app.dockspace().state.borrow_mut();
            state.drained = true;
            state.application_actions.finish_shutdown_exhausted();
            event_loop.set_control_flow(ControlFlow::Wait);
            event_loop.exit();
        }
        Ok(())
    }

    pub(super) fn retry_initial_placement(
        &mut self,
        id: WindowId,
    ) -> Result<(), NativeRuntimeError> {
        finish_initial_placement(self.windows.retry_initial_placement(id, |resource| {
            resource.prepared.then_some(resource.window.as_ref())
        }))?;
        Ok(())
    }

    pub(super) fn service_initial_placements(&mut self) -> Result<(), NativeRuntimeError> {
        if self.is_stopping() {
            return Ok(());
        }
        let now = Instant::now();
        loop {
            let result = self.windows.retry_initial_placements(now, |resource| {
                resource.prepared.then_some(resource.window.as_ref())
            });
            if finish_initial_placement(result)?.is_some() {
                return Ok(());
            }
        }
    }

    fn observe_windows(&mut self, event_loop: &ActiveEventLoop) -> Result<(), NativeRuntimeError> {
        let mut state = self.app.dockspace().state.borrow_mut();
        // Commit the earlier record prefix before trying to append another complete snapshot.
        if state.session.has_pending_native_input() {
            return Ok(());
        }
        if let Some(&binding) = self.pending_input_retirements.front() {
            // Drain this terminal before recording destruction or the next binding's terminal.
            state.session.report_native_input_binding_retired(binding)?;
            self.pending_input_retirements.pop_front();
            return Ok(());
        }
        let close_limit = state.storage.map_or(usize::MAX, |limit| limit.close_slots);
        let mut close_count = self
            .windows
            .windows()
            .iter()
            .filter(|(_, _, record)| record.close == NativeCloseState::Requested)
            .count();
        for (_, _, record) in self.windows.iter_mut() {
            if close_count >= close_limit {
                break;
            }
            if (record.close_pending || state.stopping)
                && record.close == NativeCloseState::Clear
                && record.close_ack.is_none()
            {
                record.close = NativeCloseState::Requested;
                record.close_pending = false;
                state.close_progress.record_request();
                close_count += 1;
            }
        }
        let decorated = self
            .root
            .filter(|_| state.child_decorations())
            .and_then(|id| self.windows.windows().binding(id))
            .and_then(|binding| self.windows.windows().get(binding));
        let areas = self
            .work_areas
            .refresh(event_loop, decorated.map(|record| record.window.as_ref()));
        if self
            .windows
            .observe(&mut state.session, areas, |_, record, pending| {
                record.facts(pending)
            })?
        {
            let mut cancellations = 0;
            for (_, _, record) in self.windows.iter_mut() {
                record.create = None;
                record.input_ack = None;
                cancellations += usize::from(record.close_ack.take().is_some());
            }
            self.close_cancellations += cancellations;
        }
        if !state.stopping && !state.session.has_pending_native_input() {
            let mut focused = self
                .windows
                .windows()
                .iter()
                .filter(|(_, _, window)| window.window.has_focus());
            let focus = match (focused.next(), focused.next()) {
                (Some((binding, _, _)), None)
                    if state.session.native_binding_can_report_focus(binding) =>
                {
                    NativeGlobalFocus::Dock(binding)
                }
                _ => NativeGlobalFocus::Unknown,
            };
            if self.observed_focus != focus {
                state.session.report_native_global_focus(focus)?;
                self.observed_focus = focus;
            }
        }
        self.windows.drain_retirements(&mut state.session)?;
        if !state.session.has_pending_native_input()
            && let Some(&retired) = self.pending_placement_retirements.front()
            && !self.receivers.references_binding(retired)
        {
            state.session.report_native_binding_quiescence(retired)?;
            self.pending_placement_retirements.pop_front();
        }
        Ok(())
    }

    fn service_frame(&mut self) -> Result<Option<HostFrameReport>, NativeRuntimeError> {
        let mut state = self.app.dockspace().state.borrow_mut();
        if let Some(close) = self.close_requests.front().copied()
            && !state.session.has_pending_native_input()
        {
            if state.stopping {
                state.session.retire_native_window_for_shutdown(close)?;
            } else {
                let root = self.root.and_then(|id| self.windows.windows().binding(id));
                if let Some(action) = state
                    .close_policy
                    .request(root == Some(close.binding().window()))
                {
                    state.session.request_native_surface_close(close, action)?;
                } else {
                    state.session.cancel_native_surface_close(close)?;
                }
            }
            self.close_requests.pop_front();
        }
        if !state.session.has_pending_native_input()
            && let Some(result) = self.effect_results.pop_front()
        {
            record_effect_result(&mut state.session, result)?;
        }
        let pending_native = state.session.has_pending_native_input();
        let stopping = state.stopping;
        let pending_create = state.session.has_pending_native_create();
        if stopping {
            self.local_actions.clear();
            self.pending_focus.clear();
            self.touch_menu = None;
        }
        let pending_actions = !self.local_actions.is_empty() || !self.pending_focus.is_empty();
        let shutdown_cancellations = if stopping && !pending_native {
            state
                .session
                .pending_native_close_plans()
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        if !pending_native
            && !pending_actions
            && self.close_decisions.is_empty()
            && shutdown_cancellations.is_empty()
            && (stopping || !state.application_actions.has_queued())
            && !pending_create
            && !self.native_report_pending
        {
            return Ok(None);
        }
        let state = &mut *state;
        let published = state.session.version();
        let mut frame = state
            .session
            .begin_native_host_frame(|query| self.receivers.resolve(query))?;
        let mut work = pending_native || self.native_report_pending;
        let mut submitted = None;
        if !frame.native_input_pending() {
            for (binding, action, focus) in self.local_actions.drain(..) {
                if frame
                    .native_surface_bindings_for_window(binding.window())
                    .any(|current| current == binding)
                {
                    frame.submit_deferred_surface_action(action.resolve(focus))?;
                }
                work = true;
            }
            for (binding, artifact, observation) in self.pending_focus.drain(..) {
                if frame
                    .presented_surface(binding.surface())
                    .is_some_and(|current| current.matches_presentation_artifact(artifact))
                {
                    frame.submit_pane_focus_observation(observation)?;
                }
                work = true;
            }
            if stopping {
                self.close_decisions.clear();
                // A terminal host shutdown supersedes outstanding user decisions. Cancel
                // these plans before issuing a fresh, layout-retaining retirement request.
                for plan in shutdown_cancellations {
                    if let Some(item) = plan.items().iter().find(|item| {
                        item.state() == CloseItemDecisionState::Pending
                            || item.deferred_token().is_some()
                    }) {
                        if let Some(token) = item.deferred_token() {
                            frame.continue_deferred_close(
                                plan.request(),
                                token,
                                DeferredCloseDecision::Veto,
                            )?;
                        } else {
                            frame.resolve_close(
                                plan.request(),
                                item.token(),
                                CloseDecision::Veto,
                            )?;
                        }
                        work = true;
                    }
                }
            } else {
                for request in self.close_decisions.drain(..) {
                    let tokens: Vec<_> = frame
                        .pending_close_decisions(request)
                        .map(|item| item.token())
                        .collect();
                    for token in tokens {
                        frame.resolve_close(request, token, CloseDecision::Allow)?;
                    }
                    work = true;
                }
                submitted = state
                    .application_actions
                    .submit_queued(&mut frame, published)?;
                work |= submitted.is_some();
            }
            if pending_create && submitted.is_none() {
                work |= if stopping {
                    frame.cancel_next_native_create()?
                } else {
                    frame.advance_next_native_surface_create()?
                };
            }
        }
        if !work {
            return Ok(None);
        }
        let report = frame.commit()?;
        state
            .close_progress
            .record_cancellations(std::mem::take(&mut self.close_cancellations));
        if state.settle_action(submitted, &report)? {
            for (_, id, _) in self.windows.windows().iter() {
                self.repaint.for_window(id).request(Instant::now());
            }
        }
        Ok(Some(report))
    }

    pub(super) fn accept_report(
        &mut self,
        report: &mut HostFrameReport,
    ) -> Result<(), NativeRuntimeError> {
        self.record_drag_feedback(report);
        self.native_report_pending = report.native_input_pending();
        self.receivers
            .commit_presentations(report.surface_presentation_commits());
        let (digest, retired) = self.windows.accept_report(report).map_err(|error| {
            NativeRuntimeError::native("apply native binding continuation", error)
        })?;
        for &binding in digest.admissions() {
            if let Some(record) = self.windows.window_mut(binding.window())
                && std::mem::take(&mut record.adopted)
            {
                record.window.set_window_level(record.options.level());
            }
            self.settle_provisional_handoff(binding.window());
        }
        let mut redraw_root = !digest.admissions().is_empty()
            || !retired.is_empty()
            || !report.notification().is_empty();
        {
            let mut state = self.app.dockspace().state.borrow_mut();
            for continuation in digest.root_continuations() {
                if state.root_surface == continuation.predecessor().surface() {
                    state.root_surface = continuation.successor().surface();
                }
            }
            for binding in retired {
                self.receivers.retire_binding(binding);
                self.moving_children
                    .retain(|child| child.binding != binding);
                if !state
                    .session
                    .recognizes_native_window_binding(binding.window())
                {
                    self.pointer.retire_binding(binding.window());
                }
                self.pending_placement_retirements.push_back(binding);
            }
            self.close_requests
                .extend(digest.close_requests().iter().copied());
            if state.manual_native_close_decisions {
                redraw_root |= !digest.close_plans().is_empty();
            } else if !state.stopping {
                self.close_decisions.extend(
                    digest
                        .close_plans()
                        .iter()
                        .filter(|plan| plan.phase() == DockspaceClosePhase::AwaitingDecision)
                        .map(|plan| plan.request()),
                );
            }
            for (_, id) in digest.dirty_windows(&state.session, self.windows.windows()) {
                self.repaint.for_window(id).request(Instant::now());
            }
            if !state.stopping
                && let Some(request) = report.inputs().iter().rev().find_map(|input| match input {
                    HostInputOutcome::Touch(DockspaceTouchEvent::ContextMenuRequested(request)) => {
                        Some(*request)
                    }
                    _ => None,
                })
            {
                let binding = state.session.native_window_bindings().find_map(|window| {
                    state
                        .session
                        .native_surface_bindings_for_window(window)
                        .find(|binding| binding.surface() == request.surface())
                });
                if let Some(binding) = binding {
                    self.touch_menu = Some((binding, request));
                    if let Some(record) = self.windows.windows().get(binding) {
                        self.repaint
                            .for_window(record.window.id())
                            .request(Instant::now());
                    }
                }
            }
            if self.touch_menu.is_some_and(|(binding, request)| {
                request.version() != state.session.version()
                    || !state.session.is_current_native_binding(binding)
            }) {
                self.touch_menu = None;
            }
            redraw_root |= state
                .application_actions
                .settle_presentation_transitions(report.presentation_transitions())
                .map_err(|()| NativeHostProtocolError::ApplicationActionOutcomeMissing)?;
        }
        self.app.dockspace().notify(report.notification());
        if redraw_root {
            self.redraw_root();
        }
        Ok(())
    }

    fn dispatch_effects(&mut self, event_loop: &ActiveEventLoop) -> Result<(), NativeRuntimeError> {
        while let Some(request) = self.windows.take_next_effect() {
            match request.operation().clone() {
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
                    self.create_window(event_loop, request, binding, placement, role)?;
                }
                NativeEffectOperation::ReleaseChild { binding }
                | NativeEffectOperation::CompensatingClose { binding } => {
                    self.close_window(request, binding.window())?
                }
                NativeEffectOperation::ResolveNativeClose {
                    close,
                    resolution: NativeCloseDisposition::Accept,
                } => {
                    let binding = close.binding().window();
                    let closes_root = self
                        .root
                        .is_some_and(|id| self.windows.windows().binding(id) == Some(binding));
                    self.close_window(request, binding)?;
                    if closes_root {
                        self.app
                            .dockspace()
                            .state
                            .borrow_mut()
                            .begin_shutdown(crate::NativeRuntimeErrorKind::OperationConflict);
                    }
                }
                NativeEffectOperation::ResolveNativeClose {
                    close,
                    resolution: NativeCloseDisposition::Cancel,
                } => {
                    self.cancel_close(request, close.binding().window())?;
                }
                NativeEffectOperation::CancelRootClose { binding } => {
                    self.cancel_close(request, binding.window())?
                }
                NativeEffectOperation::RetainChild { .. } => {
                    let _ = request.begin_dispatch().accepted();
                }
                NativeEffectOperation::RequestFocus { .. }
                | NativeEffectOperation::SetPointerPassthrough { enabled: true, .. }
                    if self.is_stopping() =>
                {
                    self.effect_results
                        .push_back(request.not_applied(NativeDispatchFailure::ProviderStopped));
                }
                NativeEffectOperation::RequestFocus { binding } => {
                    if let Some(record) = self.windows.windows().get(binding) {
                        let dispatch = request.begin_dispatch();
                        record.window.focus_window();
                        let _ = dispatch.accepted();
                    } else {
                        self.effect_results.push_back(
                            request.not_applied(NativeDispatchFailure::WindowUnavailable),
                        );
                    }
                }
                NativeEffectOperation::SetPointerPassthrough { binding, enabled } => {
                    if let Some(record) = self.windows.window_mut(binding.window()) {
                        let dispatch = request.begin_dispatch();
                        if record.window.set_cursor_hittest(!enabled).is_ok() {
                            let Some(NativeEffectAcknowledgement::Input(ack)) = dispatch.accepted()
                            else {
                                return Err(
                                    NativeHostProtocolError::EffectAcknowledgementMismatch.into()
                                );
                            };
                            record.input = if enabled {
                                NativeWindowInputState::PassThrough
                            } else {
                                NativeWindowInputState::ReceivesInput
                            };
                            record.input_ack = Some(ack);
                        } else {
                            self.effect_results.push_back(
                                dispatch.not_applied(NativeDispatchFailure::AdapterRejected),
                            );
                        }
                    } else {
                        self.effect_results.push_back(
                            request.not_applied(NativeDispatchFailure::WindowUnavailable),
                        );
                    }
                }
                _ => self
                    .effect_results
                    .push_back(request.unsupported(NativeUnsupportedReason::BackendUnsupported)),
            }
        }
        Ok(())
    }

    fn create_window(
        &mut self,
        event_loop: &ActiveEventLoop,
        request: NativeEffectRequest,
        binding: NativeSurfaceBinding,
        placement: PhysicalRect,
        role: NativeSurfaceRole,
    ) -> Result<(), NativeRuntimeError> {
        let drag = match request.operation() {
            NativeEffectOperation::CreateWindow { drag_tear_off, .. } => *drag_tear_off,
            _ => None,
        };
        let matching = self
            .provisional
            .as_ref()
            .filter(|window| Some(window.drag) == drag);
        let reuse = matching.is_some_and(|window| !window.override_redirect);
        let handoff = matching
            .filter(|window| window.override_redirect)
            .map(|window| (window.content, window.window.inner_size()));
        let (options, title, at_capacity, stopping) = {
            let state = self.app.dockspace().state.borrow();
            let at_capacity = state.storage.is_some_and(|limit| {
                let owned = self.windows.window_owner_count() + self.provisional_owner_count();
                !reuse && owned >= limit.resource_slots
            });
            let title = matching.map_or_else(
                || {
                    crate::window_title::window_title(
                        state.session.view(),
                        &state.panes,
                        binding.surface(),
                    )
                },
                |window| {
                    window.content.window_title(
                        state.session.view(),
                        &state.panes,
                        binding.surface(),
                    )
                },
            );
            (
                state.options_for(binding.surface()),
                title,
                at_capacity,
                state.stopping,
            )
        };
        if at_capacity || stopping {
            self.effect_results
                .push_back(request.not_applied(if stopping {
                    NativeDispatchFailure::ProviderStopped
                } else {
                    NativeDispatchFailure::AdapterRejected
                }));
            return Ok(());
        }
        let Ok(mut attributes) = window_attributes(
            options
                .attributes(title.clone())
                .with_visible(false)
                .with_active(false),
            placement,
        ) else {
            self.effect_results
                .push_back(request.not_applied(NativeDispatchFailure::AdapterRejected));
            return Ok(());
        };
        if let Some((_, client_size)) = handoff {
            attributes = attributes.with_inner_size(client_size);
        }
        let dispatch = request.begin_dispatch();
        let mut initial_outer_bounds = Some(placement);
        let mut record = if reuse {
            let provisional = self
                .provisional
                .take()
                .expect("exact provisional window matched");
            if provisional.window.set_cursor_hittest(true).is_err() {
                self.provisional = Some(provisional);
                self.effect_results
                    .push_back(dispatch.not_applied(NativeDispatchFailure::AdapterRejected));
                return Ok(());
            }
            let window = provisional.window;
            if let Some(renderer) = &mut self.renderer {
                renderer.resize(window.id(), window.inner_size());
            }
            self.repaint.for_window(window.id()).resume();
            window.set_title(&title);
            let adopted_options = NativeChildWindowOptions {
                window_level: provisional.options.window_level,
                ..options.clone()
            };
            let decorations_changed = adopted_options.decorations.unwrap_or(true)
                != provisional.options.decorations.unwrap_or(true);
            adopted_options.apply_changes(&window, &provisional.options);
            if !decorations_changed && request_outer_bounds(&window, placement).is_ok() {
                initial_outer_bounds = None;
            }
            let mut record = ManagedWindow::new(window, provisional.integration, role, true);
            record.adopted = true;
            record
        } else {
            let window_sequence = self
                .output_window_sequence
                .checked_add(1)
                .ok_or(NativeHostProtocolError::OutputSequenceExhausted)?;
            let Ok(window) = event_loop.create_window(attributes) else {
                self.effect_results
                    .push_back(dispatch.not_applied(NativeDispatchFailure::AdapterRejected));
                return Ok(());
            };
            let window = Arc::new(window);
            let prepared = self.renderer.as_mut().is_some_and(|renderer| {
                renderer
                    .attach_window(Arc::clone(&window), self.options.clear_color)
                    .is_ok()
            });
            self.output_window_sequence = window_sequence;
            let viewport = ViewportId::from_hash_of(("dockspace-child", window_sequence));
            self.managed_window(event_loop, window, viewport, role, prepared)
        };
        let Some(NativeEffectAcknowledgement::Create(ack)) = dispatch.accepted() else {
            let id = record.window.id();
            self.repaint.remove(id);
            if let Some(renderer) = &mut self.renderer {
                renderer.detach_window(id);
            }
            return Err(NativeHostProtocolError::EffectAcknowledgementMismatch.into());
        };
        let window = Arc::clone(&record.window);
        let id = window.id();
        let prepared = record.prepared;
        if prepared
            && let Some((content, _)) = handoff
            && let Some(renderer) = &mut self.renderer
        {
            // Keep the override-redirect window on screen while the WM establishes the
            // managed window's real geometry and core waits for its semantic first frame.
            super::provisional::paint_drag_frame(
                renderer,
                &window,
                &mut record.integration,
                content,
                &self.app.dockspace().state.borrow(),
                true,
                event_loop,
            );
        }
        record.create = Some(ack);
        record.options = options;
        record.title = title;
        if let Err((error, _)) = self
            .windows
            .insert(binding, id, record, initial_outer_bounds)
        {
            self.repaint.remove(id);
            if let Some(renderer) = &mut self.renderer {
                renderer.detach_window(id);
            }
            return Err(NativeRuntimeError::native("register native child", error));
        }
        if prepared
            && handoff.is_some()
            && let Some(drag) = drag
        {
            self.accept_provisional_handoff(drag, binding.window());
        }
        if prepared {
            if window.is_visible() != Some(true) {
                show_without_activation(&window);
            }
            self.request_redraw(id);
        }
        self.redraw_root();
        Ok(())
    }

    fn close_window(
        &mut self,
        request: NativeEffectRequest,
        binding: NativeWindowBinding,
    ) -> Result<(), NativeRuntimeError> {
        if self.windows.windows().get(binding).is_none() {
            self.effect_results
                .push_back(request.not_applied(NativeDispatchFailure::WindowUnavailable));
            return Ok(());
        }
        let Some(NativeEffectAcknowledgement::Close(ack)) = request.begin_dispatch().accepted()
        else {
            return Err(NativeHostProtocolError::EffectAcknowledgementMismatch.into());
        };
        self.retire_window(binding, Some(ack));
        Ok(())
    }

    fn cancel_close(
        &mut self,
        request: NativeEffectRequest,
        binding: NativeWindowBinding,
    ) -> Result<(), NativeRuntimeError> {
        if let Some(record) = self.windows.window_mut(binding) {
            let Some(NativeEffectAcknowledgement::Close(ack)) = request.begin_dispatch().accepted()
            else {
                return Err(NativeHostProtocolError::EffectAcknowledgementMismatch.into());
            };
            record.close = NativeCloseState::Clear;
            record.close_ack = Some(ack);
            self.redraw_root();
        } else {
            self.effect_results
                .push_back(request.not_applied(NativeDispatchFailure::WindowUnavailable));
        }
        Ok(())
    }

    fn retire_window(
        &mut self,
        binding: NativeWindowBinding,
        close: Option<NativeCloseEffectAcknowledgement>,
    ) {
        self.settle_provisional_handoff(binding);
        let state = self.app.dockspace().state.borrow();
        if let Some(record) = self.windows.retire_window(&state.session, binding, close) {
            self.moving_children
                .retain(|child| child.binding.window() != binding);
            self.pointer.retire_binding(binding);
            if state.session.recognizes_native_window_binding(binding) {
                self.pending_input_retirements.push_back(binding);
            }
            self.receivers.retire_window(binding);
            let id = record.window.id();
            self.repaint.remove(id);
            if let Some(renderer) = &mut self.renderer {
                renderer.detach_window(id);
            }
            self.windows.mark_outputs_retired(binding);
        }
    }

    pub(super) fn request_close(&mut self, id: WindowId) {
        let Some(binding) = self.windows.windows().binding(id) else {
            return;
        };
        let Some(record) = self.windows.window_mut(binding) else {
            return;
        };
        if record.close == NativeCloseState::Clear {
            record.close_pending = true;
        }
    }

    fn refresh_child_options(&mut self) {
        let state = self.app.dockspace().state.borrow();
        for (binding, id, record) in self.windows.iter_mut() {
            if Some(id) == self.root {
                continue;
            }
            let Some(surface) = state
                .session
                .native_surface_bindings_for_window(binding)
                .next()
                .map(NativeSurfaceBinding::surface)
            else {
                continue;
            };
            let options = state.options_for(surface);
            if options != record.options {
                let applied = if record.adopted {
                    NativeChildWindowOptions {
                        window_level: record.options.window_level,
                        ..options.clone()
                    }
                } else {
                    options.clone()
                };
                applied.apply_changes(&record.window, &record.options);
                record.options = options;
            }
            let view = state.session.view();
            if view.surface(surface).is_some() {
                let title = crate::window_title::window_title(view, &state.panes, surface);
                if title != record.title {
                    record.window.set_title(&title);
                    record.title = title;
                }
            }
        }
    }

    fn refresh_pending_work(&self) {
        let mut work = NativePendingWork::default();
        work.include(
            NativeWaitReason::WindowRetirement,
            self.windows.has_retiring_windows()
                || !self.pending_input_retirements.is_empty()
                || !self.pending_placement_retirements.is_empty(),
        );
        work.include(
            NativeWaitReason::PlatformEffect,
            self.windows.has_pending_effects()
                || !self.effect_results.is_empty()
                || !self.close_requests.is_empty()
                || !self.close_decisions.is_empty(),
        );
        work.include(
            NativeWaitReason::LocalAction,
            !self.local_actions.is_empty() || !self.pending_focus.is_empty(),
        );
        work.include(
            NativeWaitReason::Presentation,
            self.receivers.has_pending_commit(),
        );
        work.include(
            NativeWaitReason::WindowTransition,
            self.moving_child_restore_deadline().is_some(),
        );
        work.include(
            NativeWaitReason::HostEvents,
            self.native_report_pending
                || self
                    .windows
                    .windows()
                    .iter()
                    .any(|(_, _, record)| record.close_pending),
        );
        self.app.dockspace().state.borrow_mut().host_work = work;
    }
}

pub(super) fn show_without_activation(window: &Window) {
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::WindowExtMacOS as _;
        window.set_visible_non_activating(true);
    }
    #[cfg(not(target_os = "macos"))]
    window.set_visible(true);
}

fn record_effect_result(
    session: &mut DockspaceSession,
    result: NativeEffectResult,
) -> Result<(), NativeRuntimeError> {
    session
        .report_native_effect_result(result)
        .map_err(|error| NativeRuntimeError::native("settle native effect", error))
}

fn record_pointer_device_removal(
    state: &mut crate::app::AppState<impl PaneView>,
    pointer: &mut crate::pointer_event::NativePointerState,
    device: DeviceId,
) -> Result<(), NativeRuntimeError> {
    if !state.stopping {
        pointer.remove_device(device, &mut state.session)?;
    }
    Ok(())
}

fn finish_initial_placement<T>(
    result: Result<T, WindowPlacementError>,
) -> Result<Option<T>, NativeRuntimeError> {
    match result {
        Ok(result) => Ok(Some(result)),
        // The host discarded this override. Publish the window's actual geometry and let
        // later windows in a timed batch try their own initial placement.
        Err(WindowPlacementError::DecorationsExceedBounds { .. }) => Ok(None),
        Err(error) => Err(NativeRuntimeError::native("place native window", error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::model::{DockspaceLayout, DockspaceNode, ItemId, SurfaceId};
    use egui_dockspace::{DockStyle, PaneResponse};
    use winit::dpi::PhysicalSize;

    struct Panes;

    impl PaneView for Panes {
        fn title(&self, _: ItemId) -> Option<egui::WidgetText> {
            None
        }

        fn ui(&mut self, _: ItemId, _: &mut Ui) -> PaneResponse {
            PaneResponse::default()
        }
    }

    #[test]
    fn device_removal_stops_recording_semantic_input_during_shutdown() {
        let style = DockStyle::default();
        let layout =
            DockspaceLayout::single(DockspaceNode::central_tabs([ItemId::new(1)])).unwrap();
        let session = DockspaceSession::from_layout_with_presentation_config(
            layout,
            Default::default(),
            style.presentation_config().unwrap(),
        )
        .unwrap();
        let app = NativeDockspaceApp::new(
            Id::unique("runner-device-removal"),
            session,
            SurfaceId::new(1),
            Panes,
            style,
        )
        .unwrap();
        let mut pointer = crate::pointer_event::NativePointerState::default();
        let device = DeviceId::dummy();

        {
            let mut state = app.state.borrow_mut();
            let before = state.session.native_input_recorded_count();
            record_pointer_device_removal(&mut state, &mut pointer, device).unwrap();
            assert_eq!(state.session.native_input_recorded_count(), before + 1);
        }
        app.request_shutdown();
        let mut state = app.state.borrow_mut();
        let before = state.session.native_input_recorded_count();
        record_pointer_device_removal(&mut state, &mut pointer, device).unwrap();
        assert_eq!(state.session.native_input_recorded_count(), before);
    }

    #[test]
    fn small_decorated_child_uses_observed_geometry_when_initial_outer_bounds_do_not_fit() {
        // An undecorated root cannot supply an inset estimate before opening this child.
        let too_small = WindowPlacementError::DecorationsExceedBounds {
            requested: PhysicalSize::new(64, 24),
            client: PhysicalSize::new(64, 24),
            outer: PhysicalSize::new(80, 56),
        };
        assert!(matches!(
            finish_initial_placement::<()>(Err(too_small)),
            Ok(None)
        ));
        assert!(matches!(finish_initial_placement(Ok(true)), Ok(Some(true))));
        assert!(finish_initial_placement::<()>(Err(WindowPlacementError::SizeOutOfRange)).is_err());
    }
}
