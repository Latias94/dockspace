//! Owns passive drag visuals outside the managed window registry.

use std::time::Duration;

use dockspace::{
    geometry::{PhysicalRect, ScaleFactor},
    model::{DockspaceView, ItemId, NodeKey, SurfaceId},
    runtime::{
        HostFrameReport,
        native::{NativeDragTearOff, NativeDragTearOffStatus, TearOffMode},
        paint::SurfacePresentationResult,
        pointer::{DockspaceManipulationStatus, PointerId},
    },
};
use dockspace_winit::native::{request_outer_bounds, window_attributes};
use egui_dockspace::{native_support, winit::WinitIntegration};
use winit::dpi::{PhysicalPosition, PhysicalSize, Position};

use super::{lifecycle::show_without_activation, *};
use crate::app::AppState;

pub(super) struct ProvisionalWindow {
    pub(super) drag: NativeDragTearOff,
    pub(super) pointer: PointerId,
    pub(super) window: Arc<Window>,
    pub(super) integration: WinitIntegration,
    pub(super) visible: bool,
    pub(super) wants_visible: bool,
    pub(super) override_redirect: bool,
    pub(super) content: DragContent,
    pub(super) options: crate::NativeChildWindowOptions,
    source: SurfaceId,
    last_placement: PhysicalRect,
    painted: bool,
}

pub(super) struct ProvisionalHandoff<W = Arc<Window>> {
    binding: NativeWindowBinding,
    window: W,
}

impl<W> ProvisionalHandoff<W> {
    fn accept<P>(
        active: &mut Option<P>,
        handoffs: &mut Vec<Self>,
        binding: NativeWindowBinding,
        matches: impl FnOnce(&P) -> bool,
        into_window: impl FnOnce(P) -> W,
    ) {
        if let Some(window) = active.take_if(|window| matches(window)) {
            handoffs.push(Self {
                binding,
                window: into_window(window),
            });
        }
    }

    fn take(handoffs: &mut Vec<Self>, binding: NativeWindowBinding) -> Option<Self> {
        let index = handoffs
            .iter()
            .position(|handoff| handoff.binding == binding)?;
        Some(handoffs.swap_remove(index))
    }
}

#[derive(Clone, Copy)]
pub(super) struct DragContent {
    item: Option<ItemId>,
    subtree: Option<NodeKey>,
}

impl DragContent {
    pub(super) fn window_title(
        self,
        view: DockspaceView<'_>,
        panes: &impl PaneView,
        target: SurfaceId,
    ) -> String {
        let subtree = self.subtree.and_then(|key| view.node(key));
        crate::window_title::provisional_window_title(view, panes, target, self.item, subtree)
    }
}

pub(super) struct MovingChild {
    drag: NativeDragTearOff,
    pub(super) binding: NativeSurfaceBinding,
    original: ChildGeometry,
    placed: PhysicalRect,
    terminal: Option<DockspaceManipulationStatus>,
    restore: Option<CancelledChildRestore>,
}

impl<A: NativeMultiviewApp> NativeDockspaceRunner<'_, A> {
    pub(super) fn provisional_key(&self) -> Option<(PointerId, NativeDragTearOff)> {
        let window = self.provisional.as_ref()?;
        Some((window.pointer, window.drag))
    }

    pub(super) fn provisional_owner_count(&self) -> usize {
        usize::from(self.provisional.is_some()) + self.handoff_overlays.len()
    }

    pub(super) fn accept_provisional_handoff(
        &mut self,
        drag: NativeDragTearOff,
        binding: NativeWindowBinding,
    ) {
        // Preserve the last buffer until the managed child reaches first-live admission.
        ProvisionalHandoff::accept(
            &mut self.provisional,
            &mut self.handoff_overlays,
            binding,
            |window| window.drag == drag && window.override_redirect,
            |window| {
                self.repaint.remove(window.window.id());
                window.window
            },
        );
    }

    pub(super) fn settle_provisional_handoff(&mut self, binding: NativeWindowBinding) {
        if let Some(handoff) = ProvisionalHandoff::take(&mut self.handoff_overlays, binding) {
            self.retire_handoff_overlay(handoff);
        }
    }

    fn retire_handoff_overlay(&mut self, handoff: ProvisionalHandoff) {
        handoff.window.set_visible(false);
        self.detach_provisional(handoff.window.id());
    }

    pub(super) fn retire_drag_visuals(&mut self) {
        let (active, handoffs) = take_stopped_drag_visuals(
            &mut self.provisional,
            &mut self.handoff_overlays,
            &mut self.moving_children,
        );
        if let Some(window) = active {
            self.retire_provisional(window);
        }
        for handoff in handoffs {
            self.retire_handoff_overlay(handoff);
        }
    }

    pub(super) fn external_drag_motion(
        &self,
        binding: NativeWindowBinding,
        event: &WindowEvent,
    ) -> bool {
        let Some(window) = self.provisional.as_ref().filter(|window| window.visible) else {
            return false;
        };
        let WindowEvent::CursorMoved { facts, .. } = event else {
            return false;
        };
        use winit::event::PointerWindowRoute;
        let state = self.app.dockspace().state.borrow();
        facts.desktop_position.is_some()
            && matches!(
                facts.hover,
                PointerWindowRoute::Foreign | PointerWindowRoute::None
            )
            && facts.capture != PointerWindowRoute::Foreign
            && self.pointer.pointer_for_event(event) == Some(window.pointer)
            && state.session.native_drag_tear_off_status(window.drag)
                == NativeDragTearOffStatus::Active
            && state
                .session
                .native_surface_bindings_for_window(binding)
                .any(|binding| binding.surface() == window.source)
    }

    pub(super) fn external_drag_visual(
        &self,
    ) -> Option<(SurfaceId, native_support::NativeDragVisual)> {
        let state = self.app.dockspace().state.borrow();
        let is_active = |drag| {
            state.session.native_drag_tear_off_status(drag) == NativeDragTearOffStatus::Active
        };
        if let Some(window) = self
            .provisional
            .as_ref()
            .filter(|window| window.visible && is_active(window.drag))
        {
            return Some((window.source, native_support::NativeDragVisual::Provisional));
        }
        let child = self.moving_children.iter().find(|child| {
            is_active(child.drag) && state.session.is_current_native_binding(child.binding)
        })?;
        Some((
            child.binding.surface(),
            native_support::NativeDragVisual::ExistingWindow,
        ))
    }

    pub(super) fn record_drag_feedback(&mut self, report: &HostFrameReport) {
        for child in &mut self.moving_children {
            if let Some(terminal) = report
                .manipulation_feedback()
                .iter()
                .rev()
                .find(|feedback| {
                    feedback.matches_native_drag(child.drag)
                        && !matches!(feedback.status(), DockspaceManipulationStatus::Pending(_))
                })
            {
                child.terminal = Some(terminal.status());
            }
        }
    }

    pub(super) fn moving_child_restore_deadline(&self) -> Option<Instant> {
        self.moving_children
            .iter()
            .filter_map(|child| child.restore.as_ref().map(|restore| restore.retry_at))
            .min()
    }

    pub(super) fn sync_drag_visual(&mut self, event_loop: &ActiveEventLoop) {
        if self.is_stopping() {
            self.retire_drag_visuals();
            return;
        }
        let (placement, retire_provisional) = {
            let state = self.app.dockspace().state.borrow();
            if state.session.has_pending_native_input() {
                return;
            }
            let retired = |drag| {
                state.session.native_drag_tear_off_status(drag) == NativeDragTearOffStatus::Retired
            };
            let gesture_window = state
                .session
                .native_pointer_gesture_source()
                .map(|(_, source)| source.window());
            let now = Instant::now();
            self.moving_children.retain_mut(|child| {
                if !state.session.is_current_native_binding(child.binding) {
                    return false;
                }
                let Some(record) = self.windows.windows().get(child.binding) else {
                    return false;
                };
                if !retired(child.drag) {
                    return true;
                }
                if !restores_cancelled_child(child.terminal)
                    || gesture_window == Some(child.binding.window())
                {
                    return false;
                }
                child
                    .restore
                    .get_or_insert_with(|| CancelledChildRestore::new(now))
                    .retry(
                        now,
                        child.original,
                        || ChildGeometry::capture(&record.window),
                        |placement| placement.apply(&record.window),
                    )
            });
            let retire_provisional = self
                .provisional
                .as_ref()
                .is_some_and(|window| retired(window.drag));
            let placement = state.session.native_drag_tear_off_preview().map(|preview| {
                let item = preview.payload.selected_item;
                let subtree = preview.payload.subtree.map(|node| node.key());
                DragPlacement {
                    key: preview.key,
                    pointer: preview.pointer,
                    active: state.session.native_drag_tear_off_status(preview.key)
                        == NativeDragTearOffStatus::Active,
                    mode: preview.mode,
                    host_surface: preview.host_surface,
                    target_surface: preview.target_surface,
                    content: DragContent { item, subtree },
                    outer: preview.placement,
                    client: preview.content_placement,
                }
            });
            (placement, retire_provisional)
        };
        if retire_provisional && let Some(window) = self.provisional.take() {
            self.retire_provisional(window);
        }
        let Some(placement) = placement else {
            return;
        };
        if let TearOffMode::MoveExistingWindow { binding } = placement.mode {
            self.follow_managed_child(binding, &placement);
            return;
        }
        let Some(outer) = placement.outer else {
            if self.provisional_key() == Some((placement.pointer, placement.key)) {
                self.hide_provisional();
            }
            return;
        };
        if self.provisional.is_none() && placement.active {
            self.provisional = self.open_provisional(event_loop, &placement);
        }
        if let Some(window) = &mut self.provisional
            && window.drag == placement.key
        {
            let bounds = if window.window.is_decorated() {
                outer
            } else {
                placement.client.unwrap_or(outer)
            };
            window.follow(bounds);
            window.content = placement.content;
            window.wants_visible = true;
            if !window.visible {
                if window.painted {
                    self.show_provisional();
                } else {
                    self.draw_provisional(event_loop);
                }
            }
        }
    }

    fn open_provisional(
        &mut self,
        event_loop: &ActiveEventLoop,
        placement: &DragPlacement,
    ) -> Option<ProvisionalWindow> {
        let override_redirect = x11(event_loop);
        let (options, title) = {
            let state = self.app.dockspace().state.borrow();
            let needed = if override_redirect { 2 } else { 1 };
            if state.storage.is_some_and(|limit| {
                self.windows.window_owner_count() + self.provisional_owner_count() + needed
                    > limit.resource_slots
            }) {
                return None;
            }
            let title = placement.content.window_title(
                state.session.view(),
                &state.panes,
                placement.target_surface,
            );
            (state.options_for(placement.target_surface), title)
        };
        let options = crate::NativeChildWindowOptions {
            decorations: Some(!override_redirect && options.decorations.unwrap_or(true)),
            window_level: Some(egui::WindowLevel::AlwaysOnTop),
            resizable: None,
            min_inner_size: None,
            max_inner_size: None,
            ..options
        };
        let decorated = options.decorations == Some(true);
        let bounds = if decorated {
            placement.outer
        } else {
            placement.client
        }?;
        let attributes = options
            .attributes(title)
            .with_visible(false)
            .with_active(false);
        #[cfg(target_os = "linux")]
        let attributes = {
            use winit::platform::x11::WindowAttributesExtX11 as _;
            attributes.with_override_redirect(override_redirect)
        };
        let attributes = window_attributes(attributes, bounds).ok()?;
        let window = Arc::new(event_loop.create_window(attributes).ok()?);
        window.set_cursor_hittest(false).ok()?;
        request_outer_bounds(&window, bounds).ok()?;
        self.renderer
            .as_mut()?
            .attach_window(Arc::clone(&window), self.options.clear_color)
            .ok()?;
        let viewport = ViewportId::from_hash_of(("dockspace-drag", placement.key));
        // In-place adoption must reuse the accessibility adapter created before this first show.
        let integration =
            self.window_integration(event_loop, &window, viewport, !override_redirect);
        Some(ProvisionalWindow {
            drag: placement.key,
            pointer: placement.pointer,
            source: placement.host_surface,
            window,
            integration,
            visible: false,
            wants_visible: true,
            last_placement: bounds,
            override_redirect,
            content: placement.content,
            options,
            painted: false,
        })
    }

    fn show_provisional(&mut self) {
        if let Some(window) = &mut self.provisional {
            show_without_activation(&window.window);
            window.visible = true;
            // The first AppKit order can constrain a new frame to the visible screen.
            position_window(&window.window, window.last_placement);
            let id = window.window.id();
            self.request_redraw(id);
        }
    }

    fn hide_provisional(&mut self) {
        if let Some(window) = &mut self.provisional {
            window.wants_visible = false;
            if window.visible {
                window.window.set_visible(false);
                window.visible = false;
            }
            self.repaint.remove(window.window.id());
        }
    }

    fn retire_provisional(&mut self, window: ProvisionalWindow) {
        if window.visible {
            window.window.set_visible(false);
        }
        self.detach_provisional(window.window.id());
    }

    pub(super) fn process_provisional_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        id: WindowId,
        event: &WindowEvent,
    ) -> bool {
        if matches!(event, WindowEvent::Destroyed) {
            return self.destroy_active_provisional(id) || self.process_handoff_event(id, event);
        }
        let Some(window) = self
            .provisional
            .as_mut()
            .filter(|window| window.window.id() == id)
        else {
            return self.process_handoff_event(id, event);
        };
        match event {
            WindowEvent::Moved(_)
            | WindowEvent::Resized(_)
            | WindowEvent::ScaleFactorChanged { .. }
            | WindowEvent::ThemeChanged(_)
            | WindowEvent::Occluded(_) => {
                let wants_visible = window.wants_visible;
                let _ = window.integration.on_window_event(&window.window, event);
                if let WindowEvent::Resized(size) = event
                    && let Some(renderer) = &mut self.renderer
                {
                    renderer.resize(id, *size);
                }
                let recovered = matches!(
                    event,
                    WindowEvent::Resized(_)
                        | WindowEvent::ScaleFactorChanged { .. }
                        | WindowEvent::Occluded(false)
                );
                if wants_visible && recovered {
                    self.repaint.for_window(id).resume();
                    self.request_redraw(id);
                } else if wants_visible && matches!(event, WindowEvent::ThemeChanged(_)) {
                    self.request_redraw(id);
                }
            }
            WindowEvent::RedrawRequested if window.wants_visible => {
                self.draw_provisional(event_loop);
            }
            _ => {}
        }
        true
    }

    fn process_handoff_event(&mut self, id: WindowId, event: &WindowEvent) -> bool {
        let Some(index) = self
            .handoff_overlays
            .iter()
            .position(|handoff| handoff.window.id() == id)
        else {
            return false;
        };
        if matches!(event, WindowEvent::Destroyed) {
            self.detach_provisional(id);
            self.handoff_overlays.swap_remove(index);
        }
        true
    }

    fn destroy_active_provisional(&mut self, id: WindowId) -> bool {
        let app = self.app.dockspace();
        let windows = self.windows.windows();
        let Some(_window) = take_destroyed_provisional(
            &mut self.provisional,
            id,
            &mut self.repaint,
            |window| window.window.id(),
            |window| {
                let state = app.state.borrow();
                windows.iter().find_map(|(binding, id, _)| {
                    state
                        .session
                        .native_surface_bindings_for_window(binding)
                        .any(|binding| {
                            binding.surface() == window.source
                                && state.session.is_current_native_binding(binding)
                        })
                        .then_some(id)
                })
            },
        ) else {
            return false;
        };
        if let Some(renderer) = &mut self.renderer {
            renderer.detach_window(id);
        }
        true
    }

    fn detach_provisional(&mut self, id: WindowId) {
        self.repaint.remove(id);
        if let Some(renderer) = &mut self.renderer {
            renderer.detach_window(id);
        }
    }

    pub(super) fn draw_provisional(&mut self, event_loop: &ActiveEventLoop) {
        if self.is_stopping() {
            self.retire_drag_visuals();
            return;
        }
        let (Some(window), Some(renderer)) = (&mut self.provisional, &mut self.renderer) else {
            return;
        };
        if !window.wants_visible {
            return;
        }
        let id = window.window.id();
        let repaint = self.repaint.for_window(id);
        let now = Instant::now();
        if repaint.is_deferred(now) {
            repaint.request(now);
            return;
        }
        repaint.frame_started(now);
        let terminal = paint_drag_frame(
            renderer,
            &window.window,
            &mut window.integration,
            window.content,
            &self.app.dockspace().state.borrow(),
            !window.visible,
            event_loop,
        );
        if terminal == SurfacePresentationResult::Presented {
            window.painted = true;
            renderer.repaint_pacing(id).apply(repaint, now);
            if !window.visible {
                self.show_provisional();
            }
        } else {
            let mut pacing = renderer.repaint_pacing(id);
            if !window.visible {
                // A hidden window cannot wait for a compositor redraw.
                pacing.backoff.get_or_insert(Duration::from_millis(32));
                pacing.auto_retry = true;
            }
            pacing.apply(repaint, now);
        }
    }

    fn follow_managed_child(&mut self, binding: NativeWindowBinding, placement: &DragPlacement) {
        let moving = self
            .moving_children
            .iter_mut()
            .find(|child| child.drag == placement.key);
        let last = moving.as_ref().map(|child| child.placed);
        // A dock preview holds the previous placement and keeps the original for cancellation.
        let Some(bounds) = child_preview_position(placement.outer, last) else {
            return;
        };
        let state = self.app.dockspace().state.borrow();
        let Some(source) = state
            .session
            .native_surface_bindings_for_window(binding)
            .find(|source| {
                source.surface() == placement.host_surface
                    && state.session.is_current_native_binding(*source)
            })
        else {
            return;
        };
        let Some(record) = self.windows.windows().get(source) else {
            return;
        };
        if let Some(child) = moving {
            if child.binding == source && request_outer_bounds(&record.window, bounds).is_ok() {
                child.placed = bounds;
            }
        } else if placement.active
            && let Some(original) = ChildGeometry::capture(&record.window)
            && request_outer_bounds(&record.window, bounds).is_ok()
        {
            self.moving_children.push(MovingChild {
                drag: placement.key,
                binding: source,
                original,
                placed: bounds,
                terminal: None,
                restore: None,
            });
        }
    }
}

fn take_destroyed_provisional<P>(
    active: &mut Option<P>,
    destroyed: WindowId,
    repaint: &mut MultiWindowRepaintScheduler<WindowId>,
    window_id: impl FnOnce(&P) -> WindowId,
    source_window: impl FnOnce(&P) -> Option<WindowId>,
) -> Option<P> {
    let window = active.take_if(|window| window_id(window) == destroyed)?;
    repaint.remove(destroyed);
    if let Some(source) = source_window(&window) {
        repaint.for_window(source).request(Instant::now());
    }
    Some(window)
}

fn take_stopped_drag_visuals<P, H, M>(
    active: &mut Option<P>,
    handoffs: &mut Vec<H>,
    moving_children: &mut Vec<M>,
) -> (Option<P>, Vec<H>) {
    moving_children.clear();
    (active.take(), std::mem::take(handoffs))
}

fn child_preview_position(
    outer: Option<PhysicalRect>,
    last: Option<PhysicalRect>,
) -> Option<PhysicalRect> {
    outer.filter(|&bounds| last != Some(bounds))
}

fn restores_cancelled_child(terminal: Option<DockspaceManipulationStatus>) -> bool {
    matches!(
        terminal,
        Some(DockspaceManipulationStatus::Cancelled(_) | DockspaceManipulationStatus::Rejected(_))
    )
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ChildGeometry {
    origin: PhysicalPosition<i32>,
    outer_size: PhysicalSize<u32>,
    client_size: PhysicalSize<u32>,
    scale: ScaleFactor,
}

impl ChildGeometry {
    fn capture(window: &Window) -> Option<Self> {
        if window.is_visible() == Some(false)
            || (!cfg!(target_os = "macos") && window.is_minimized() == Some(true))
        {
            return None;
        }
        let scale = ScaleFactor::new(window.scale_factor()).ok()?;
        let origin = window.outer_position().ok()?;
        let client_size = window.inner_size();
        let outer_size = window.outer_size();
        if client_size.width == 0
            || client_size.height == 0
            || outer_size.width < client_size.width
            || outer_size.height < client_size.height
            || client_size != window.inner_size()
            || origin != window.outer_position().ok()?
            || scale != ScaleFactor::new(window.scale_factor()).ok()?
        {
            return None;
        }
        Some(Self {
            origin,
            outer_size,
            client_size,
            scale,
        })
    }

    fn restore_position(self) -> Position {
        // AppKit interprets physical positions using the window's current backing scale.
        if cfg!(target_os = "macos") {
            Position::Logical(self.origin.to_logical(self.scale.get()))
        } else {
            Position::Physical(self.origin)
        }
    }
}

#[derive(Debug, PartialEq)]
struct ChildRestorePlacement {
    origin: Option<Position>,
    client_size: Option<PhysicalSize<u32>>,
}

impl ChildRestorePlacement {
    fn apply(self, window: &Window) {
        if let Some(origin) = self.origin {
            window.set_outer_position(origin);
        }
        if let Some(size) = self.client_size {
            let _ = window.request_inner_size(size);
        }
    }
}

struct CancelledChildRestore {
    retry_at: Instant,
    expires_at: Instant,
    delay: Duration,
    requested_client: bool,
}

impl CancelledChildRestore {
    fn new(now: Instant) -> Self {
        Self {
            retry_at: now,
            expires_at: now + Duration::from_secs(1),
            delay: Duration::from_millis(32),
            requested_client: false,
        }
    }

    fn retry(
        &mut self,
        now: Instant,
        original: ChildGeometry,
        observe: impl FnOnce() -> Option<ChildGeometry>,
        request: impl FnOnce(ChildRestorePlacement),
    ) -> bool {
        if now >= self.expires_at {
            return false;
        }
        if now < self.retry_at {
            return true;
        }
        if let Some(observed) = observe() {
            if self.requested_client && observed == original {
                return false;
            }
            let at_original_scale = observed.scale == original.scale;
            let at_original_origin = observed.origin == original.origin;
            // Put the origin back first across displays, then resize in the original DPI.
            // Send both original values at least once, ordering them after any last drag move.
            let origin = (!self.requested_client || !at_original_scale || !at_original_origin)
                .then(|| original.restore_position());
            let client_size = (at_original_origin
                && at_original_scale
                && (!self.requested_client || observed.client_size != original.client_size))
                .then_some(original.client_size);
            if origin.is_some() || client_size.is_some() {
                request(ChildRestorePlacement {
                    origin,
                    client_size,
                });
                self.requested_client |= client_size.is_some();
            }
        }
        self.retry_at = (now + self.delay).min(self.expires_at);
        self.delay = (self.delay * 2).min(Duration::from_millis(128));
        true
    }
}

struct DragPlacement {
    key: NativeDragTearOff,
    pointer: PointerId,
    active: bool,
    mode: TearOffMode,
    host_surface: SurfaceId,
    target_surface: SurfaceId,
    content: DragContent,
    outer: Option<PhysicalRect>,
    client: Option<PhysicalRect>,
}

impl ProvisionalWindow {
    fn follow(&mut self, bounds: PhysicalRect) {
        if self.last_placement == bounds {
            return;
        }
        if self.last_placement.size() == bounds.size() {
            position_window(&self.window, bounds);
        } else if request_outer_bounds(&self.window, bounds).is_ok() {
            if !self.visible {
                self.painted = false;
            }
        } else {
            return;
        }
        self.last_placement = bounds;
    }
}

fn position_window(window: &Window, bounds: PhysicalRect) {
    if let Ok(attributes) = window_attributes(Window::default_attributes(), bounds)
        && let Some(position) = attributes.position
    {
        window.set_outer_position(position);
    }
}

pub(super) fn paint_drag_frame(
    renderer: &mut WgpuRenderer,
    window: &Arc<Window>,
    integration: &mut WinitIntegration,
    content: DragContent,
    state: &AppState<impl PaneView>,
    hidden: bool,
    event_loop: &ActiveEventLoop,
) -> SurfacePresentationResult {
    let mut input = integration.take_input(window);
    input.events.clear();
    input.focused = false;
    let context = integration.context().clone();
    let subtree = content
        .subtree
        .and_then(|key| state.session.view().node(key));
    let decorated = window.is_decorated();
    let output = context.run_ui(input, |ui| {
        native_support::paint_dragged_content_with_chrome(
            ui,
            &state.style,
            &state.panes,
            content.item,
            subtree,
            state.session.policy(),
            decorated,
        );
    });
    let primitives = context.tessellate(output.shapes, output.pixels_per_point);
    renderer.stage_textures(output.textures_delta);
    renderer.resize(window.id(), window.inner_size());
    #[cfg(target_os = "macos")]
    let terminal = if hidden {
        renderer.paint_with_acquisition(
            window.id(),
            window,
            output.pixels_per_point,
            &primitives,
            |acquire| {
                dockspace_native_platform::with_hidden_drawable(&**window, acquire);
            },
        )
    } else {
        renderer.paint(window.id(), window, output.pixels_per_point, &primitives)
    };
    #[cfg(not(target_os = "macos"))]
    let terminal = {
        let _ = hidden;
        renderer.paint(window.id(), window, output.pixels_per_point, &primitives)
    };
    handle_drag_platform_output(terminal, output.platform_output, |output| {
        // Passive frames send no viewport commands or their associated close and render actions.
        let _ = integration.handle_output(window, event_loop, output, []);
    });
    terminal
}

fn handle_drag_platform_output(
    terminal: SurfacePresentationResult,
    mut output: egui::PlatformOutput,
    handle: impl FnOnce(egui::PlatformOutput),
) {
    if terminal != SurfacePresentationResult::Presented {
        output.accesskit_update = None;
    }
    handle(output);
}

fn x11(_event_loop: &ActiveEventLoop) -> bool {
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::ActiveEventLoopExtX11 as _;
        _event_loop.is_x11()
    }
    #[cfg(not(target_os = "linux"))]
    false
}

#[cfg(test)]
mod tests;
