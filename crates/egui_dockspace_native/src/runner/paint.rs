//! Egui encoding and synchronous settlement for one physical window.

#[cfg(feature = "motion")]
use std::time::Duration;

use dockspace::{
    model::SurfaceId,
    runtime::{
        DockspaceHostFrame, DockspaceSession, DockspaceUpdate, HostFrameReport,
        paint::{
            PaintedSurfaceOutput, SurfacePresentationResult, SurfaceWork, SurfaceWorkDeferred,
        },
    },
};
use egui_dockspace::{
    native_support::{self, DeferredEguiSurfaceAction},
    winit::ActionRequested,
};

use super::{composition::NativePaintMapping, *};
use crate::{
    app::AppState,
    host_frame::{NativePaintInput, NativeSurfacePaint, paint_surface},
    receiver::NativeReceiverPass,
};

struct PaintRun {
    update: Option<DockspaceUpdate>,
    placements: Option<Vec<NativeSurfacePlacement>>,
    paints: Vec<NativeSurfacePaint>,
    actions: Vec<LocalAction>,
    menu: Option<egui_dockspace::DockMenuAction>,
    staged_touch_menu: bool,
}

type LocalAction = (
    NativeSurfaceBinding,
    Id,
    DeferredEguiSurfaceAction,
    Option<Id>,
);

impl PaintRun {
    fn new() -> Self {
        Self {
            update: None,
            placements: None,
            paints: Vec::new(),
            actions: Vec::new(),
            menu: None,
            staged_touch_menu: false,
        }
    }

    fn encode<P: PaneView>(&mut self, mut cx: Encode<'_, P>) -> Result<(), NativeRuntimeError> {
        let state = &mut *cx.state;
        let first_pass = self.update.is_none();
        let root = cx.region.ui.ctx().viewport_id() == ViewportId::ROOT;
        let mut frame = match self.update.take() {
            Some(update) => {
                if cx.region.placements != self.placements {
                    return Err(NativeHostProtocolError::RootCompositionMissing.into());
                }
                let mut frame = state.session.resume_update(update)?;
                frame.restart_encoding_pass()?;
                frame
            }
            None => {
                let mut frame = state
                    .session
                    .begin_native_host_frame(|query| cx.receivers.resolve(query))?;
                if root && !frame.native_window_placements_are_frozen(cx.binding) {
                    match cx.region.placements.as_deref() {
                        Some(placements)
                            if !native_placements_match(&frame, cx.binding, placements) =>
                        {
                            frame.set_native_surface_placements(cx.binding, placements)?;
                        }
                        None if !uses_root_client_area(&frame, cx.binding, state.root_surface) => {
                            frame.use_native_root_client_area(cx.binding, state.root_surface)?;
                        }
                        _ => {}
                    }
                }
                self.placements = cx.region.placements.clone();
                #[cfg(feature = "motion")]
                frame.set_motion(state.motion.frame(cx.now, &cx.region.ui))?;
                frame
            }
        };
        self.paints.clear();
        let bindings: Vec<_> = frame
            .native_surface_bindings_for_window(cx.binding)
            .collect();
        let frozen = root && frame.native_window_placements_are_frozen(cx.binding);
        let placements = cx
            .region
            .placements
            .filter(|placements| !frozen || native_placements_match(&frame, cx.binding, placements))
            .or_else(|| {
                if !frozen {
                    return None;
                }
                // A close decision owns the exact roster until the OS clears or
                // destroys it. Keep painting that roster while the app can vote.
                let committed: Vec<_> = bindings
                    .iter()
                    .filter_map(|&binding| frame.native_surface_explicit_placement(binding))
                    .collect();
                (!committed.is_empty()).then_some(committed)
            });
        let mut regions = Vec::new();
        let mut scale_matches = true;
        if let Some(placements) = placements {
            let parent = &mut cx.region.ui;
            let parent_transform = parent
                .ctx()
                .layer_transform_to_global(parent.layer_id())
                .unwrap_or_default();
            for placement in placements {
                let mapping = NativePaintMapping::new(
                    placement,
                    parent.ctx().pixels_per_point(),
                    parent.clip_rect(),
                    parent_transform,
                )?;
                let ui = mapping.child_ui(parent, state.instance, placement.surface());
                regions.push((placement.surface(), ui, true));
            }
        } else if let [binding] = bindings.as_slice() {
            scale_matches = !root
                || frame
                    .native_surface_placement(*binding)
                    .is_none_or(|placement| uses_observed_client_scale(&cx.region.ui, placement));
            if !scale_matches {
                // Egui applies a requested zoom at pass start. Wait for the
                // next native observation before presenting pixels at that scale.
                cx.region.ui.ctx().request_repaint();
            }
            regions.push((binding.surface(), cx.region.ui, false));
        }
        if first_pass {
            for (surface, ui, _) in regions.iter().filter(|_| scale_matches) {
                let actual = frame.view().surface(*surface).map(|view| {
                    let rect = ui.available_rect_before_wrap();
                    let context = ui.ctx();
                    native_support::sample_host_focus(
                        context,
                        view,
                        &state.panes,
                        ui.make_persistent_id((state.instance, "workspace-focus", *surface)),
                        context
                            .layer_transform_to_global(ui.layer_id())
                            .map_or(rect, |transform| transform * rect),
                        cx.receivers.presented_focus_bindings(
                            *surface,
                            context.viewport_id(),
                            frame.presented_surface(*surface),
                        ),
                    )
                });
                if let Some(actual) = actual {
                    frame.report_host_focus(*surface, actual)?;
                }
            }
            frame.begin_encoding_pass()?;
        }
        let scheduled = frame.surfaces();
        let mut ready = scale_matches
            && !regions.is_empty()
            && regions
                .iter()
                .all(|(surface, _, _)| scheduled.contains(surface));
        if ready {
            for (surface, ui, placed) in &regions {
                let should_measure = match frame.surface_work(*surface)? {
                    SurfaceWork::Ready(plan) => plan.measurement_refresh().is_allowed(),
                    SurfaceWork::Deferred(SurfaceWorkDeferred::Unmeasured) => true,
                    SurfaceWork::Deferred(SurfaceWorkDeferred::OutputCapacity) => false,
                };
                if should_measure {
                    let rect = if *placed {
                        ui.max_rect()
                    } else {
                        ui.available_rect_before_wrap()
                    };
                    let popup = if *placed {
                        ui.clip_rect()
                    } else {
                        ui.ctx().input(egui::InputState::content_rect)
                    };
                    native_support::measure_surface(
                        &mut frame,
                        *surface,
                        ui,
                        rect,
                        popup,
                        &state.panes,
                        &state.style,
                    )?;
                }
                ready &= matches!(frame.surface_work(*surface)?, SurfaceWork::Ready(_));
            }
        }
        if ready {
            for (surface, mut ui, _) in regions {
                let binding = bindings
                    .iter()
                    .copied()
                    .find(|binding| binding.surface() == surface)
                    .ok_or(NativeHostProtocolError::PaintedOutputMismatch)?;
                if let Some((menu_binding, menu)) = cx.touch_menu
                    && menu_binding == binding
                    && frame.version() == menu.version()
                {
                    native_support::stage_touch_context_menu(&ui, state.instance, menu);
                    self.staged_touch_menu = true;
                }
                let mut paint = paint_surface(
                    &mut frame,
                    state.instance,
                    surface,
                    &mut ui,
                    &mut state.panes,
                    &state.style,
                    NativePaintInput {
                        config: &state.input,
                        drag_visual: cx
                            .external_preview
                            .filter(|(source, _)| *source == surface)
                            .map(|(_, visual)| visual)
                            .unwrap_or_default(),
                    },
                )?;
                for action in paint.take_local_actions() {
                    let origin = action.origin();
                    let deferred = action.into_deferred();
                    let focused = ui.ctx().memory(|memory| memory.focused());
                    if let Some((_, _, previous, _)) = self
                        .actions
                        .iter()
                        .find(|(owner, source, _, _)| *owner == binding && *source == origin)
                    {
                        if !previous.same_intent(&deferred) {
                            return Err(NativeHostProtocolError::PaintedOutputMismatch.into());
                        }
                    } else {
                        self.actions.push((binding, origin, deferred, focused));
                    }
                }
                self.menu = self.menu.take().or_else(|| paint.take_menu_action());
                self.paints.push(paint);
            }
        } else {
            for (surface, ui, _) in &regions {
                if let Some(view) = frame.view().surface(*surface) {
                    native_support::retain_skipped_surface_input_state(
                        ui.ctx(),
                        state.instance,
                        view,
                        &state.panes,
                    );
                }
            }
        }
        self.update = Some(frame.suspend());
        Ok(())
    }

    fn finish(
        &mut self,
        state: &mut AppState<impl PaneView>,
        full_output: &mut egui::FullOutput,
    ) -> Result<Option<(HostFrameReport, bool)>, NativeRuntimeError> {
        let update = self.update.take();
        if state.stopping {
            // App UI or an egui output hook can stop the host before this update publishes.
            return Ok(None);
        }
        let update = update.ok_or(NativeHostProtocolError::RootCompositionMissing)?;
        let mut frame = state.session.resume_update(update)?;
        let ready = !self.paints.is_empty();
        let proven = ready
            && self
                .paints
                .iter()
                .all(|paint| paint.transient_visuals_complete())
            && native_support::validate_final_outputs(
                self.paints.iter().map(|paint| &**paint),
                full_output,
            );
        if proven {
            for paint in &mut self.paints {
                if !paint.confirm_into(&mut frame)? {
                    return Err(NativeHostProtocolError::PaintedOutputMismatch.into());
                }
            }
        } else if ready {
            // An output hook invalidated the encoded output. Freeze the last on-screen buffer
            // and discard this pass's unproven contributions before publishing its input.
            frame.restart_encoding_pass()?;
        }
        native_support::defer_unpainted_surfaces(&mut frame)?;
        let report = frame.commit()?;
        Ok(Some((report, proven)))
    }
}

fn uses_root_client_area(
    frame: &DockspaceHostFrame<'_>,
    window: NativeWindowBinding,
    root: SurfaceId,
) -> bool {
    let mut current = frame.native_surface_bindings_for_window(window);
    current.next().is_some_and(|binding| {
        binding.surface() == root && frame.native_surface_explicit_placement(binding).is_none()
    }) && current.next().is_none()
}

fn uses_observed_client_scale(ui: &Ui, placement: NativeSurfacePlacement) -> bool {
    let rendered = f64::from(ui.ctx().pixels_per_point());
    let observed = placement.scale_factor().get();
    // Egui multiplies native scale and zoom in f32, while the host observes in f64.
    (observed - rendered).abs() <= observed * f64::from(f32::EPSILON) * 2.0
}

fn native_placements_match(
    frame: &DockspaceHostFrame<'_>,
    window: NativeWindowBinding,
    placements: &[NativeSurfacePlacement],
) -> bool {
    if placements.is_empty() {
        return false;
    }
    // The current roster has at most one binding per surface. Matching every
    // current placement at equal cardinality also detects repeated declarations.
    let mut current = frame.native_surface_bindings_for_window(window);
    let matched = current
        .by_ref()
        .take(placements.len())
        .filter(|&binding| {
            frame
                .native_surface_explicit_placement(binding)
                .is_some_and(|placement| placements.contains(&placement))
        })
        .count();
    matched == placements.len() && current.next().is_none()
}

struct Encode<'a, P> {
    state: &'a mut AppState<P>,
    region: RootRegion,
    binding: NativeWindowBinding,
    receivers: &'a NativeReceiverStore,
    touch_menu: Option<(NativeSurfaceBinding, DockspaceContextMenuRequest)>,
    external_preview: Option<(SurfaceId, native_support::NativeDragVisual)>,
    #[cfg(feature = "motion")]
    now: Duration,
}

impl<A: NativeMultiviewApp> NativeDockspaceRunner<'_, A> {
    pub(super) fn draw(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
    ) -> Result<(), NativeRuntimeError> {
        if self.app.dockspace().state.borrow().stopping {
            return Ok(());
        }
        self.retry_initial_placement(id)?;
        self.advance(event_loop)?;
        if self.app.dockspace().state.borrow().stopping {
            return Ok(());
        }
        let Some(binding) = self.windows.windows().binding(id) else {
            return Ok(());
        };
        let Some(record) = self.windows.windows().get(binding) else {
            return Ok(());
        };
        let window = Arc::clone(&record.window);
        let viewport = record.integration.viewport_id();
        let root = viewport == ViewportId::ROOT;
        self.repaint.for_window(id).frame_started(Instant::now());
        let mut viewports = self
            .windows
            .windows()
            .iter()
            .map(|(_, _, state)| {
                let viewport = state.integration.viewport_id();
                (viewport, state.last_viewport.clone())
            })
            .collect::<egui::ViewportIdMap<_>>();
        let Some(record) = self.windows.window_mut(binding) else {
            return Ok(());
        };
        let mut input = record.integration.take_input(&window);
        let now = self.started_at.elapsed();
        // The long-press deadline and its paint sample share the runner clock.
        input.time = Some(now.as_secs_f64());
        let mut current = input.viewport().clone();
        current.parent = (!root).then_some(ViewportId::ROOT);
        viewports.insert(viewport, current.clone());
        current.events.clear();
        record.last_viewport = current;
        input.viewports = viewports;
        let context = self.context.clone();
        self.output_sequence = self
            .output_sequence
            .checked_add(1)
            .ok_or(NativeHostProtocolError::OutputSequenceExhausted)?;
        let output_key = NativeOutputKey {
            window: id,
            viewport,
            sequence: self.output_sequence,
        };
        context.data_mut(|data| data.insert_temp(native_output_id(), output_key));
        let mut draw = PaintRun::new();
        let mut pass_result = Ok(());
        let external_preview = self.external_drag_visual();
        let renderer = self
            .renderer
            .as_mut()
            .ok_or(NativeHostProtocolError::PaintedOutputMismatch)?;
        let mut output = context.run_ui(input, |ui| {
            if pass_result.is_err() || self.app.dockspace().state.borrow().stopping {
                return;
            }
            let mut native_frame = NativeFrame {
                window: &window,
                work_areas: &self.work_areas,
                region: None,
                duplicate: false,
            };
            if root {
                // Keep egui's per-viewport memory alive for the physical children we own.
                // Winit creates, paints, and destroys them independently of this declaration.
                for (_, _, state) in self.windows.windows().iter() {
                    let child = state.integration.viewport_id();
                    if child != ViewportId::ROOT {
                        context.show_viewport_deferred(
                            child,
                            egui::ViewportBuilder::default(),
                            |_, _| {},
                        );
                    }
                }
                if let Some(window) = &self.provisional {
                    context.show_viewport_deferred(
                        window.integration.viewport_id(),
                        egui::ViewportBuilder::default(),
                        |_, _| {},
                    );
                }
                self.app.ui(ui, &mut native_frame);
            } else {
                native_frame.show(ui);
            }
            let mut state = self.app.dockspace().state.borrow_mut();
            if state.stopping {
                return;
            }
            pass_result = match native_frame.region {
                Some(region) if !native_frame.duplicate => draw.encode(Encode {
                    state: &mut state,
                    region,
                    binding,
                    receivers: &self.receivers,
                    touch_menu: self.touch_menu,
                    external_preview,
                    #[cfg(feature = "motion")]
                    now,
                }),
                _ => Err(NativeHostProtocolError::RootCompositionMissing.into()),
            };
        });
        context.data_mut(|data| data.remove::<NativeOutputKey>(native_output_id()));
        // Texture changes remain ordered even when this run cannot publish a surface.
        renderer.stage_textures(std::mem::take(&mut output.textures_delta));
        pass_result?;
        let finished = draw.finish(&mut self.app.dockspace().state.borrow_mut(), &mut output)?;
        let presentation = if let Some((mut report, proven)) = finished {
            let outputs = report.take_painted_outputs();
            self.accept_report(&mut report)?;
            self.settle_window_output(
                event_loop,
                OutputDraw {
                    binding,
                    viewport,
                    window,
                    output,
                    outputs,
                    draw,
                    proven,
                },
            )?
        } else {
            drop(window);
            SurfacePresentationResult::Dropped
        };
        self.advance(event_loop)?;
        self.app.frame_finished(NativeFrameReport {
            output: output_key,
            presentation,
        });
        Ok(())
    }

    fn settle_window_output(
        &mut self,
        event_loop: &ActiveEventLoop,
        frame: OutputDraw,
    ) -> Result<SurfacePresentationResult, NativeRuntimeError> {
        let OutputDraw {
            binding,
            viewport,
            window,
            mut output,
            outputs,
            mut draw,
            proven,
        } = frame;
        let id = window.id();
        let mut eligible = !self.is_stopping() && proven && !outputs.is_empty();
        let staged = if eligible {
            let pass =
                NativeReceiverPass::capture(&self.context, viewport, output.pixels_per_point);
            let bindings: Vec<_> = self
                .app
                .dockspace()
                .state
                .borrow()
                .session
                .native_surface_bindings_for_window(binding)
                .collect();
            match pass.and_then(|pass| {
                NativeReceiverStore::stage_outputs(
                    &pass,
                    binding,
                    &bindings,
                    &outputs,
                    &draw.paints,
                )
            }) {
                Ok(staged) => Some(staged),
                Err(_) => {
                    eligible = false;
                    None
                }
            }
        } else {
            None
        };
        let Some(renderer) = self.renderer.as_mut() else {
            return Err(NativeHostProtocolError::PaintedOutputMismatch.into());
        };
        let terminal = if eligible {
            let pixels = output.pixels_per_point;
            let primitives = self
                .context
                .tessellate(std::mem::take(&mut output.shapes), pixels);
            renderer.paint(id, &window, pixels, &primitives)
        } else {
            SurfacePresentationResult::Dropped
        };
        let pacing = eligible.then(|| renderer.repaint_pacing(id));
        let mut requested = !eligible && (!draw.paints.is_empty() || proven);
        if !outputs.is_empty() {
            let mut state = self.app.dockspace().state.borrow_mut();
            if !state.stopping && terminal == SurfacePresentationResult::Presented {
                for mut paint in draw.paints.drain(..) {
                    if let Some(observation) = paint.take_pane_focus_observation()
                        && let Some((binding, artifact)) =
                            surface_artifact(&state.session, binding, paint.surface(), &outputs)
                    {
                        self.pending_focus.push((binding, artifact, observation));
                    }
                    requested |= paint.pane_focus_needs_repaint();
                    #[cfg(feature = "motion")]
                    {
                        requested |= paint_motion_needs_repaint(&state.session, &paint);
                    }
                }
            }
            state
                .session
                .report_surface_presentations(outputs, terminal)?;
            self.native_report_pending = true;
            if let Some(staged) =
                staged.filter(|_| terminal == SurfacePresentationResult::Presented)
            {
                self.receivers.renderer_presented(staged);
            }
        }
        if self.is_stopping() {
            return Ok(terminal);
        }
        self.local_actions.extend(
            draw.actions
                .into_iter()
                .map(|(binding, _, action, focus)| (binding, action, focus)),
        );
        if draw.staged_touch_menu && proven {
            self.touch_menu = None;
        }
        if let Some(menu) = draw.menu {
            self.app
                .dockspace()
                .state
                .borrow_mut()
                .panes
                .on_menu_action(menu);
            self.redraw_root();
        }
        let mut commands = Vec::new();
        for (target, pass) in output.viewport_output {
            if target == viewport {
                commands = pass.commands;
                if let Some(deadline) = Instant::now().checked_add(pass.repaint_delay) {
                    self.repaint.for_window(id).request(deadline);
                }
            } else if !pass.commands.is_empty()
                && let Some(binding) = self.binding_for_viewport(target)
                && let Some(state) = self.windows.window_mut(binding)
            {
                state.commands.extend(pass.commands);
                let id = state.window.id();
                self.request_redraw(id);
            }
        }
        if let Some(state) = self.windows.window_mut(binding) {
            let mut pending = std::mem::take(&mut state.commands);
            pending.extend(commands);
            if terminal != SurfacePresentationResult::Presented {
                output.platform_output.accesskit_update = None;
            }
            let result = state.integration.handle_output(
                &window,
                event_loop,
                output.platform_output,
                pending,
            );
            if result.close_requested {
                self.request_close(id);
            }
            requested |= result.repaint
                || result
                    .actions
                    .iter()
                    .any(|action| matches!(action, ActionRequested::PaintWhileHidden));
            if result
                .actions
                .iter()
                .any(|action| matches!(action, ActionRequested::Screenshot(_)))
            {
                return Err(WinitError::ScreenshotUnsupported.into());
            }
        }
        if requested {
            self.request_redraw(id);
        }
        if let Some(pacing) = pacing {
            pacing.apply(self.repaint.for_window(id), Instant::now());
        }
        Ok(terminal)
    }
}

struct OutputDraw {
    binding: NativeWindowBinding,
    viewport: ViewportId,
    window: Arc<Window>,
    output: egui::FullOutput,
    outputs: Vec<PaintedSurfaceOutput>,
    draw: PaintRun,
    proven: bool,
}

fn surface_artifact(
    session: &DockspaceSession,
    window: NativeWindowBinding,
    surface: SurfaceId,
    outputs: &[PaintedSurfaceOutput],
) -> Option<(NativeSurfaceBinding, SurfacePresentationArtifact)> {
    let output = outputs.iter().find(|output| output.surface() == surface)?;
    let binding = session
        .native_surface_bindings_for_window(window)
        .find(|binding| output.matches_native_binding(*binding))?;
    Some((binding, output.presentation_artifact()))
}

#[cfg(feature = "motion")]
fn paint_motion_needs_repaint(session: &DockspaceSession, paint: &NativeSurfacePaint) -> bool {
    paint.motion_needs_repaint() || session.surface_motion_is_active(paint.surface())
}

#[cfg(test)]
mod tests;
