//! Owns passive drag visuals outside the managed window registry.

use std::time::Duration;

use dockspace::{
    geometry::PhysicalRect,
    model::{ItemId, NodeKey, SurfaceId},
    runtime::{
        native::{NativeDragTearOff, NativeDragTearOffStatus, TearOffMode},
        paint::SurfacePresentationResult,
        pointer::PointerId,
    },
};
use dockspace_winit::native::{request_outer_bounds, window_attributes};
use egui_dockspace::{native_support, winit::WinitIntegration};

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
    pub(super) handoff: Option<NativeWindowBinding>,
    pub(super) content: DragContent,
    pub(super) options: crate::NativeChildWindowOptions,
    source: SurfaceId,
    last_placement: PhysicalRect,
    painted: bool,
}

#[derive(Clone, Copy)]
pub(super) struct DragContent {
    item: Option<ItemId>,
    subtree: Option<NodeKey>,
}

pub(super) struct MovingChild {
    drag: NativeDragTearOff,
    binding: NativeWindowBinding,
    source: SurfaceId,
    original: PhysicalRect,
    placed: Option<PhysicalRect>,
}

impl<A: NativeMultiviewApp> NativeDockspaceRunner<'_, A> {
    pub(super) fn provisional_key(&self) -> Option<(PointerId, NativeDragTearOff)> {
        let window = self.provisional.as_ref()?;
        Some((window.pointer, window.drag))
    }

    pub(super) fn external_drag_motion(
        &self,
        binding: NativeWindowBinding,
        event: &WindowEvent,
    ) -> bool {
        let Some(window) = self
            .provisional
            .as_ref()
            .filter(|window| window.visible && window.handoff.is_none())
        else {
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
            .filter(|window| window.visible && window.handoff.is_none() && is_active(window.drag))
        {
            return Some((window.source, native_support::NativeDragVisual::Provisional));
        }
        let child = self
            .moving_child
            .as_ref()
            .filter(|child| child.placed.is_some() && is_active(child.drag))?;
        Some((
            child.source,
            native_support::NativeDragVisual::ExistingWindow,
        ))
    }

    pub(super) fn sync_drag_visual(&mut self, event_loop: &ActiveEventLoop) {
        let (placement, retire_provisional, retire_moving, stopping) = {
            let state = self.app.dockspace().state.borrow();
            let quiescent = !state.session.has_pending_native_input();
            let retired = |drag| {
                quiescent
                    && state.session.native_drag_tear_off_status(drag)
                        == NativeDragTearOffStatus::Retired
            };
            let retire_provisional = self
                .provisional
                .as_ref()
                .is_some_and(|window| retired(window.drag));
            let retire_moving = self
                .moving_child
                .as_ref()
                .is_some_and(|window| retired(window.drag));
            let placement = quiescent
                .then(|| state.session.native_drag_tear_off_preview())
                .flatten()
                .map(|preview| {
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
            (placement, retire_provisional, retire_moving, state.stopping)
        };
        if retire_provisional {
            self.retire_provisional();
        }
        if retire_moving {
            self.restore_moving_child();
        }
        if stopping {
            self.hide_provisional();
            return;
        }
        let Some(placement) = placement else {
            return;
        };
        if let TearOffMode::MoveExistingWindow { binding } = placement.mode {
            if placement.active || self.moving_child.is_some() {
                self.follow_managed_child(binding, &placement);
            }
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
            && window.handoff.is_none()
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
                    self.draw_provisional();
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
                self.windows.window_owner_count() + needed > limit.resource_slots
            }) {
                return None;
            }
            let title = placement
                .content
                .item
                .and_then(|item| state.panes.title(item))
                .map(|title| title.text().to_owned())
                .unwrap_or_else(|| "Dockspace panel".to_owned());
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
            handoff: None,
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

    fn retire_provisional(&mut self) {
        self.hide_provisional();
        if let Some(window) = self.provisional.take() {
            self.detach_provisional(window.window.id());
        }
    }

    pub(super) fn process_provisional_event(&mut self, id: WindowId, event: &WindowEvent) -> bool {
        let Some(window) = self
            .provisional
            .as_mut()
            .filter(|window| window.window.id() == id)
        else {
            return false;
        };
        match event {
            WindowEvent::Destroyed => {
                self.detach_provisional(id);
                self.provisional = None;
            }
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
            WindowEvent::RedrawRequested if window.wants_visible => self.draw_provisional(),
            _ => {}
        }
        true
    }

    fn detach_provisional(&mut self, id: WindowId) {
        self.repaint.remove(id);
        if let Some(renderer) = &mut self.renderer {
            renderer.detach_window(id);
        }
    }

    pub(super) fn draw_provisional(&mut self) {
        let (Some(window), Some(renderer)) = (&mut self.provisional, &mut self.renderer) else {
            return;
        };
        if !window.wants_visible || window.handoff.is_some() {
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
        let Some(record) = self.windows.windows().get(binding) else {
            return;
        };
        let Some(bounds) = placement.outer else {
            self.restore_moving_child();
            return;
        };
        if self.moving_child.is_none() {
            let Ok(position) = record.window.outer_position() else {
                return;
            };
            let size = record.window.outer_size();
            let Ok(original) = PhysicalRect::new(
                f64::from(position.x),
                f64::from(position.y),
                f64::from(size.width),
                f64::from(size.height),
            ) else {
                return;
            };
            self.moving_child = Some(MovingChild {
                drag: placement.key,
                binding,
                source: placement.host_surface,
                original,
                placed: None,
            });
        }
        if let Some(current) = &mut self.moving_child
            && current.drag == placement.key
            && current.placed != Some(bounds)
            && request_outer_bounds(&record.window, bounds).is_ok()
        {
            current.placed = Some(bounds);
        }
    }

    fn restore_moving_child(&mut self) {
        if let Some(current) = self.moving_child.take()
            && let Some(record) = self.windows.windows().get(current.binding)
        {
            let _ = request_outer_bounds(&record.window, current.original);
        }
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
) -> SurfacePresentationResult {
    let mut input = integration.take_input(window);
    input.events.clear();
    input.focused = false;
    let context = integration.context().clone();
    let subtree = content
        .subtree
        .and_then(|key| state.session.view().node(key));
    let output = context.run_ui(input, |ui| {
        native_support::paint_dragged_content(
            ui,
            &state.style,
            &state.panes,
            content.item,
            subtree,
        );
    });
    let primitives = context.tessellate(output.shapes, output.pixels_per_point);
    renderer.stage_textures(output.textures_delta);
    renderer.resize(window.id(), window.inner_size());
    #[cfg(target_os = "macos")]
    if hidden {
        return renderer.paint_with_acquisition(
            window.id(),
            window,
            output.pixels_per_point,
            &primitives,
            |acquire| {
                dockspace_native_platform::with_hidden_drawable(&**window, acquire);
            },
        );
    }
    let _ = hidden;
    renderer.paint(window.id(), window, output.pixels_per_point, &primitives)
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
