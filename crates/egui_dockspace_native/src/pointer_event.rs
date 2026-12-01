//! Synchronous input routing and normalization for the native docking session.

use std::collections::BTreeMap;
use std::time::Duration;

use egui_dockspace::DockInputConfig;
use egui_winit::egui;

use dockspace::geometry::PhysicalPoint;
use dockspace::runtime::{
    DockspaceRuntimeError, DockspaceSession,
    native::{
        NativeDesktopPointerLocation, NativeDesktopPosition, NativeDragTearOff,
        NativeDragTearOffStatus, NativeLocalGeometry, NativeLocalToDesktopHandoff,
        NativePointerEvent, NativePointerHover, NativePointerInput, NativePointerLocation,
        NativePointerOwner, NativeWindowBinding, NativeWindows, NativeWorkAreaBinding,
    },
    pointer::{
        PointerButton, PointerCancelReason, PointerDeviceKind, PointerEventMetadata, PointerId,
        ScrollDelta,
    },
};
use winit::event::{DeviceId, ElementState, MouseButton, TouchPhase, WindowEvent};
use winit::event_loop::ActiveEventLoop;
use winit::keyboard::{Key, ModifiersState, NamedKey, PhysicalKey};
use winit::window::{Window, WindowId};

use crate::error::{NativeHostProtocolError, NativeRuntimeError};
use crate::event::{
    CapturedNativePointerLocation, NativePointerRouteSnapshot, NativePointerRoutes,
    NativeWindowEventRecord, live_window_binding, local_geometry, pointer_facts,
};
use crate::pointer_capture::{CaptureSource, NativePointerCapture};
use crate::pointer_observation::NativeStationaryPointer;
use crate::work_area::NativeWorkAreas;

use self::device::{
    NativeInputDeviceKey, NativePointerDeviceEntry, pointer_device, starts_reused_device_stream,
};
use self::mouse::MouseTransition;
use self::scroll::{delta_value, scroll_delta_is_finite};

mod device;
mod mouse;
mod scroll;

pub(crate) struct NativePointerContext<'a, R> {
    pub(crate) windows: &'a NativeWindows<WindowId, R>,
    pub(crate) session: &'a mut DockspaceSession,
    pub(crate) config: &'a DockInputConfig,
    pub(crate) work_areas: &'a NativeWorkAreas,
    pub(crate) provisional: Option<(PointerId, NativeDragTearOff)>,
    /// Observation time measured from the runner's monotonic start.
    pub(crate) now: Duration,
}

impl<R> NativePointerContext<'_, R> {
    pub(crate) fn binding(&self, window: WindowId) -> Option<NativeWindowBinding> {
        live_window_binding(self.windows, self.session, window)
    }

    pub(crate) fn window_id(&self, binding: NativeWindowBinding) -> Option<WindowId> {
        let (_, id, _) = self
            .windows
            .iter()
            .find(|(current, _, _)| *current == binding)?;
        (self.binding(id) == Some(binding)).then_some(id)
    }

    pub(crate) fn with_tear_off(&self, input: NativePointerInput) -> NativePointerInput {
        let desktop = match input.location() {
            NativePointerLocation::Desktop(desktop) => desktop,
            NativePointerLocation::LocalToDesktop(handoff) => handoff.desktop(),
            NativePointerLocation::NativeLocal(_) => return input,
        };
        if input.capture() == NativePointerOwner::Foreign
            || !matches!(
                input.event(),
                NativePointerEvent::Moved
                    | NativePointerEvent::ButtonReleased(PointerButton::Primary)
                    | NativePointerEvent::ContactEnded(PointerButton::Primary)
                    | NativePointerEvent::Continuation(_)
                    | NativePointerEvent::CaptureAcquired(_)
            )
        {
            return input;
        }
        let NativeDesktopPosition::Exact(point) = desktop.position() else {
            return input;
        };
        let drag = self
            .provisional
            .filter(|(pointer, drag)| {
                *pointer == input.pointer()
                    && self.session.native_drag_tear_off_status(*drag)
                        == NativeDragTearOffStatus::Active
            })
            .map(|(_, drag)| drag);
        let work_area = match desktop.hover() {
            NativePointerHover::Foreign => self.work_areas.binding_at(self.session, point),
            NativePointerHover::OutsideAll if drag.is_some() => desktop.work_area(),
            _ => None,
        };
        work_area.map_or(input, |work_area| {
            input.with_native_tear_off(work_area, drag)
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct NativePointerState {
    translator: NativePointerTranslator,
    capture: NativePointerCapture,
    stationary: NativeStationaryPointer,
    modifiers: BTreeMap<NativeWindowBinding, ModifiersState>,
    #[cfg(target_os = "linux")]
    last_drag_motion: Option<(PointerId, PhysicalPoint)>,
}

impl NativePointerState {
    pub(crate) fn pointer_for_event(&self, event: &WindowEvent) -> Option<PointerId> {
        match self.translator.devices.get(&pointer_device(event)?)? {
            NativePointerDeviceEntry::Live(device) => Some(device.pointer),
            NativePointerDeviceEntry::Removed => None,
        }
    }

    /// Records ordered input for a window still owned by this exact binding.
    /// Returns whether the session accepted new input.
    /// Commit earlier input before delivering an ordered keyboard shortcut.
    pub(crate) fn record_event<R>(
        &mut self,
        binding: NativeWindowBinding,
        window: &Window,
        event: &WindowEvent,
        modifiers: ModifiersState,
        cx: NativePointerContext<'_, R>,
    ) -> Result<bool, NativeRuntimeError> {
        if cx.binding(window.id()) != Some(binding) {
            return Ok(false);
        }
        let geometry = pointer_facts(event)
            .filter(|facts| facts.geometry.is_some())
            .and_then(|_| local_geometry(window.inner_size(), window.scale_factor()));
        self.record_bound_event(binding, event, modifiers, geometry, cx)
    }

    fn record_bound_event<R>(
        &mut self,
        binding: NativeWindowBinding,
        event: &WindowEvent,
        modifiers: ModifiersState,
        geometry: Option<NativeLocalGeometry>,
        cx: NativePointerContext<'_, R>,
    ) -> Result<bool, NativeRuntimeError> {
        let modifiers = self.modifiers.get(&binding).copied().unwrap_or(modifiers);
        match event {
            WindowEvent::ModifiersChanged(observed) => {
                // Check ingress capacity for both directives before recording either one.
                if cx
                    .session
                    .prepare_native_pointer_capacity()?
                    .is_some_and(|capacity| capacity < 2)
                {
                    return Err(NativeHostProtocolError::InputStorageUnavailable.into());
                }
                let observed = observed.state();
                let modifiers = egui_modifiers(observed);
                cx.session
                    .report_native_docking_enabled(binding, cx.config.docking_enabled(modifiers))?;
                cx.session.report_native_group_dock_mode(
                    binding,
                    cx.config.tab_group_dock_mode(modifiers),
                )?;
                self.modifiers.insert(binding, observed);
                return Ok(true);
            }
            WindowEvent::KeyboardInput {
                event,
                is_synthetic: false,
                ..
            } if event.state == ElementState::Pressed => {
                let Some((pointer, _)) = cx.session.native_pointer_gesture_source() else {
                    return Ok(false);
                };
                if key_from_event(event)
                    .is_some_and(|key| cx.config.cancel_matches(key, egui_modifiers(modifiers)))
                {
                    self.cancel_pointer(pointer, cx.session, cx.now)?;
                    return Ok(true);
                }
                return Ok(false);
            }
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Right,
                ..
            } if let Some(NativePointerDeviceEntry::Live(device)) =
                pointer_device(event).and_then(|key| self.translator.devices.get(&key))
                && device.mouse.is_pressed(PointerButton::Primary)
                && cx
                    .session
                    .native_pointer_gesture_source()
                    .is_some_and(|(pointer, _)| pointer == device.pointer) =>
            {
                self.cancel_pointer(device.pointer, cx.session, cx.now)?;
                return Ok(true);
            }
            WindowEvent::Focused(false) => {
                self.modifiers.remove(&binding);
                return Ok(false);
            }
            _ => {}
        }
        let Some(device) = pointer_device(event) else {
            return Ok(false);
        };

        let record = NativeWindowEventRecord::new(event, cx.session, binding, geometry, |window| {
            cx.binding(window)
        });
        let previous = self.translator.devices.get(&device).cloned();
        let counters = (
            self.translator.next_device_identity,
            self.translator.next_scroll_sequence,
        );
        let translation = self.translator.translate_captured_with_input(
            &record,
            cx.now,
            cx.config,
            modifiers,
            |point| cx.work_areas.binding_at(cx.session, point),
        );
        let result = match translation {
            NativePointerTranslation::NotPointer | NativePointerTranslation::Ignored => Ok(false),
            NativePointerTranslation::Input(input) => {
                let input = cx.with_tear_off(input);
                cx.session.record_native_pointer(input).map(|()| {
                    #[cfg(target_os = "linux")]
                    if input.event() == NativePointerEvent::Moved
                        && input.capture() == NativePointerOwner::Native(binding)
                        && input.delivery() == NativePointerOwner::Native(binding)
                    {
                        let desktop = match input.location() {
                            NativePointerLocation::Desktop(location) => Some(location),
                            NativePointerLocation::LocalToDesktop(handoff) => {
                                Some(handoff.desktop())
                            }
                            NativePointerLocation::NativeLocal(_) => None,
                        };
                        if let Some(NativeDesktopPosition::Exact(point)) =
                            desktop.map(NativeDesktopPointerLocation::position)
                        {
                            self.last_drag_motion = Some((input.pointer(), point));
                        }
                    }
                    true
                })
            }
            NativePointerTranslation::Restart { cancelled, pressed } => cx
                .session
                .record_native_pointer_batch([cancelled, pressed])
                .map(|()| true),
        };
        if result.is_err() {
            // Core declined the edge, so the same raw event may still be retried.
            if let Some(entry) = previous {
                self.translator.devices.insert(device, entry);
            } else {
                self.translator.devices.remove(&device);
            }
            (
                self.translator.next_device_identity,
                self.translator.next_scroll_sequence,
            ) = counters;
        } else if let Some(observed) = record.pointer_modifiers() {
            self.modifiers.insert(binding, observed);
        }
        result.map_err(Into::into)
    }

    fn cancel_pointer(
        &mut self,
        pointer: PointerId,
        session: &mut DockspaceSession,
        now: Duration,
    ) -> Result<(), DockspaceRuntimeError> {
        // An explicit cancellation supplies neither pointer position nor capture.
        session.record_native_pointer(
            NativePointerInput::new(
                pointer,
                NativePointerEvent::StreamCancelled(PointerCancelReason::ExplicitCancellation),
                NativeDesktopPointerLocation::new(
                    NativeDesktopPosition::Unknown,
                    NativePointerHover::Unknown,
                    None,
                ),
                NativePointerOwner::Unknown,
                NativePointerOwner::Unknown,
            )
            .with_metadata(PointerEventMetadata::new(PointerDeviceKind::Unknown, now)),
        )?;
        self.translator.finish_pointer_cancellation(pointer);
        Ok(())
    }

    /// Reconciles capture and samples a due continuation after the native queue has drained.
    pub(crate) fn stationary<R>(
        &mut self,
        event_loop: &ActiveEventLoop,
        cx: NativePointerContext<'_, R>,
    ) -> Result<bool, DockspaceRuntimeError> {
        if cx.session.has_pending_native_input() {
            return Ok(false);
        }
        let request = cx.session.native_pointer_capture_request();
        let source = request.and_then(|request| {
            let (device, press) = self.translator.mouse_press_for_pointer(request.pointer())?;
            let window = cx.window_id(request.source_binding().window())?;
            Some(CaptureSource {
                window,
                device,
                press: press?,
            })
        });
        self.capture.update(event_loop, request, source, cx.now);
        #[cfg(target_os = "linux")]
        if let (Some(request), Some(source)) = (request, source)
            && request.source_input()
                == dockspace::runtime::native::NativeDragSourceInput::PassThrough
            && self.capture.is_acquired(request)
            && let Some((pointer, last)) = self.last_drag_motion
            && pointer == request.pointer()
            && let Some((point, input)) = crate::pointer_observation::sample_moving_child_motion(
                event_loop, source, pointer, last, &cx,
            )
        {
            cx.session.record_native_pointer(input)?;
            self.last_drag_motion = Some((pointer, point));
            return Ok(true);
        }
        self.stationary
            .sample(event_loop, &self.translator, &self.capture, request, cx)
    }

    /// Returns the next wake on the same run-relative clock used for event recording.
    pub(crate) fn next_deadline(&self, session: &DockspaceSession) -> Option<Duration> {
        self.capture.next_deadline().or_else(|| {
            let continuation = session.native_pointer_continuation()?;
            self.stationary
                .next_sample(
                    continuation,
                    &self.translator,
                    &self.capture,
                    session.native_pointer_capture_request(),
                )
                .map(|(_, deadline)| deadline)
        })
    }

    /// Raw device IDs need not match the virtual devices attached to window events.
    pub(crate) fn remove_device(
        &mut self,
        _device: DeviceId,
        session: &mut DockspaceSession,
    ) -> Result<(), DockspaceRuntimeError> {
        session.report_native_input_device_removal()?;
        self.translator.forget_removed_devices();
        Ok(())
    }

    /// Ends local input tracking for an exact window removed from routing.
    pub(crate) fn retire_binding(&mut self, binding: NativeWindowBinding) {
        self.translator.retire_binding(binding);
        self.capture.retire_binding(binding);
        self.modifiers.remove(&binding);
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct NativePointerTranslator {
    devices: BTreeMap<NativeInputDeviceKey, NativePointerDeviceEntry>,
    next_device_identity: u64,
    next_scroll_sequence: u64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum NativePointerTranslation {
    NotPointer,
    Ignored,
    Input(NativePointerInput),
    /// One real down replaces a stream whose release never reached this host.
    Restart {
        cancelled: NativePointerInput,
        pressed: NativePointerInput,
    },
}

impl NativePointerTranslator {
    pub(crate) fn translate(
        &mut self,
        record: &NativeWindowEventRecord<'_>,
        resolve_work_area: impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
    ) -> NativePointerTranslation {
        let Some(device) = pointer_device(record.event()) else {
            return NativePointerTranslation::NotPointer;
        };
        self.translate_for_device(record, device, resolve_work_area)
    }

    #[cfg(test)]
    pub(crate) fn translate_captured(
        &mut self,
        record: &NativeWindowEventRecord<'_>,
        captured_at: Duration,
        resolve_work_area: impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
    ) -> NativePointerTranslation {
        self.translate_captured_with_input(
            record,
            captured_at,
            &DockInputConfig::default(),
            ModifiersState::empty(),
            resolve_work_area,
        )
    }

    /// Records this callback's observation time and event-time gesture directives.
    pub(crate) fn translate_captured_with_input(
        &mut self,
        record: &NativeWindowEventRecord<'_>,
        captured_at: Duration,
        config: &DockInputConfig,
        window_modifiers: ModifiersState,
        resolve_work_area: impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
    ) -> NativePointerTranslation {
        let starts_primary_press = self.starts_primary_press(record.event());
        let translation = self.translate(record, resolve_work_area);
        if matches!(
            translation,
            NativePointerTranslation::NotPointer | NativePointerTranslation::Ignored
        ) {
            return translation;
        }
        let device = match record.event() {
            WindowEvent::Touch(_) => PointerDeviceKind::Touch,
            WindowEvent::CursorMoved { .. }
            | WindowEvent::MouseInput { .. }
            | WindowEvent::PointerCaptureChanged { .. } => PointerDeviceKind::Mouse,
            _ => PointerDeviceKind::Unknown,
        };
        let mut metadata = PointerEventMetadata::new(device, captured_at);
        if let Some(modifiers) = record.pointer_modifiers() {
            let modifiers = egui_modifiers(modifiers);
            metadata = metadata
                .with_docking_enabled(config.docking_enabled(modifiers))
                .with_group_dock_mode(config.tab_group_dock_mode(modifiers));
        } else if starts_primary_press {
            // This is an initial gesture policy, not reconstructed event facts.
            // Unknown moves and releases retain core intent.
            // Core already enables docking for a new gesture without a directive.
            let modifiers = egui_modifiers(window_modifiers);
            if !config.docking_enabled(modifiers) {
                metadata = metadata.with_docking_enabled(false);
            }
            let mode = config.tab_group_dock_mode(modifiers);
            if mode == dockspace::model::TabGroupDockMode::PreserveLayout {
                metadata = metadata.with_group_dock_mode(mode);
            }
        }
        match translation {
            NativePointerTranslation::Input(input) => {
                NativePointerTranslation::Input(input.with_metadata(metadata))
            }
            NativePointerTranslation::Restart { cancelled, pressed } => {
                NativePointerTranslation::Restart {
                    cancelled: cancelled
                        .with_metadata(PointerEventMetadata::new(device, captured_at)),
                    pressed: pressed.with_metadata(metadata),
                }
            }
            NativePointerTranslation::NotPointer | NativePointerTranslation::Ignored => {
                unreachable!("non-input translations returned before metadata decoration")
            }
        }
    }

    fn starts_primary_press(&self, event: &WindowEvent) -> bool {
        if !matches!(
            event,
            WindowEvent::MouseInput {
                state: ElementState::Pressed,
                button: MouseButton::Left,
                ..
            } | WindowEvent::Touch(winit::event::Touch {
                phase: TouchPhase::Started,
                ..
            })
        ) {
            return false;
        }
        let Some(device) = pointer_device(event) else {
            return false;
        };
        if let WindowEvent::MouseInput { primary_press, .. } = event {
            self.devices.get(&device).is_none_or(|entry| match entry {
                NativePointerDeviceEntry::Live(device) => {
                    device.mouse.starts_primary_press(primary_press.as_ref())
                }
                NativePointerDeviceEntry::Removed => true,
            })
        } else {
            !matches!(
                self.devices.get(&device),
                Some(NativePointerDeviceEntry::Live(device))
                    if device.mouse.is_pressed(PointerButton::Primary)
            )
        }
    }

    fn translate_for_device(
        &mut self,
        record: &NativeWindowEventRecord<'_>,
        device: NativeInputDeviceKey,
        mut resolve_work_area: impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
    ) -> NativePointerTranslation {
        let routes = record.pointer_routes();
        if matches!(
            self.devices.get(&device),
            Some(NativePointerDeviceEntry::Removed)
        ) && !starts_reused_device_stream(record.event())
        {
            return NativePointerTranslation::Ignored;
        }

        match record.event() {
            WindowEvent::CursorMoved { .. } => self.input(
                device,
                NativePointerEvent::Moved,
                record,
                routes,
                &mut resolve_work_area,
            ),
            WindowEvent::MouseInput { state, button, .. } => {
                let button = native_button(*button);
                let event = match state {
                    ElementState::Pressed => NativePointerEvent::ButtonPressed(button),
                    ElementState::Released => NativePointerEvent::ButtonReleased(button),
                };
                self.input(device, event, record, routes, &mut resolve_work_area)
            }
            WindowEvent::PointerCaptureChanged { capture, .. } => {
                // X11 emits this callback with Unknown after invalidating a known
                // grab on unmap, reparent, destruction, or device reset. The new
                // owner is unknown, but the exact original press lost its route.
                let x11_reset = cfg!(target_os = "linux")
                    && *capture == winit::event::PointerWindowRoute::Unknown
                    && matches!(self.devices.get(&device), Some(NativePointerDeviceEntry::Live(device))
                        if matches!(device.mouse.active_press(PointerButton::Primary), Some(Some(_)))
                            && !device.mouse.active_origin_mismatch(routes));
                let event = if x11_reset {
                    NativePointerEvent::StreamCancelled(
                        PointerCancelReason::ExplicitPlatformCancellation,
                    )
                } else {
                    NativePointerEvent::CaptureChanged
                };
                self.input(device, event, record, routes, &mut resolve_work_area)
            }
            WindowEvent::MouseWheel { delta, phase, .. } => {
                let Some(delta) = delta_value(delta) else {
                    return NativePointerTranslation::Ignored;
                };
                self.scroll(
                    device,
                    delta,
                    *phase,
                    record,
                    routes,
                    &mut resolve_work_area,
                )
            }
            WindowEvent::PanGesture { delta, phase, .. } => {
                let delta = ScrollDelta::PhysicalPixels {
                    x: f64::from(delta.x),
                    y: f64::from(delta.y),
                };
                if !scroll_delta_is_finite(delta) {
                    return NativePointerTranslation::Ignored;
                }
                self.scroll(
                    device,
                    delta,
                    *phase,
                    record,
                    routes,
                    &mut resolve_work_area,
                )
            }
            WindowEvent::Touch(_) => self.touch(device, record, routes, &mut resolve_work_area),
            _ => unreachable!("pointer event classification and translation must stay aligned"),
        }
    }

    fn touch(
        &mut self,
        device: NativeInputDeviceKey,
        record: &NativeWindowEventRecord<'_>,
        routes: NativePointerRoutes,
        resolve_work_area: &mut impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
    ) -> NativePointerTranslation {
        let WindowEvent::Touch(touch) = record.event() else {
            unreachable!("touch translation only receives touch records");
        };
        let enrolled = matches!(
            self.devices.get(&device),
            Some(NativePointerDeviceEntry::Live(_))
        );
        if matches!(touch.phase, TouchPhase::Started) == enrolled {
            return NativePointerTranslation::Ignored;
        }
        if matches!(touch.phase, TouchPhase::Moved)
            && self
                .devices
                .get(&device)
                .is_some_and(|entry| entry.active_touch_origin_mismatch(routes))
        {
            return NativePointerTranslation::Ignored;
        }
        let routes = if matches!(touch.phase, TouchPhase::Cancelled)
            || matches!(touch.phase, TouchPhase::Ended)
                && self
                    .devices
                    .get(&device)
                    .is_some_and(|entry| entry.active_touch_origin_mismatch(routes))
        {
            NativePointerRoutes::from_binding(None)
        } else {
            routes
        };
        let event = match touch.phase {
            TouchPhase::Started => NativePointerEvent::ButtonPressed(PointerButton::Primary),
            TouchPhase::Moved => NativePointerEvent::Moved,
            TouchPhase::Ended => NativePointerEvent::ContactEnded(PointerButton::Primary),
            TouchPhase::Cancelled => NativePointerEvent::StreamCancelled(
                PointerCancelReason::ExplicitPlatformCancellation,
            ),
        };
        let translation = self.input(device, event, record, routes, resolve_work_area);
        if matches!(touch.phase, TouchPhase::Ended | TouchPhase::Cancelled)
            && matches!(translation, NativePointerTranslation::Input(_))
        {
            let _ = self.devices.remove(&device);
        }
        translation
    }

    fn input(
        &mut self,
        device: NativeInputDeviceKey,
        event: NativePointerEvent,
        record: &NativeWindowEventRecord<'_>,
        routes: NativePointerRoutes,
        resolve_work_area: &mut impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
    ) -> NativePointerTranslation {
        let Some(device) = self.device_mut(device) else {
            return NativePointerTranslation::Ignored;
        };
        let transition = match (event, record.event()) {
            (
                NativePointerEvent::ButtonPressed(button),
                WindowEvent::MouseInput { primary_press, .. },
            ) => device.mouse.press(button, routes, primary_press.as_ref()),
            _ => device.mouse.observe(event, routes),
        };
        if transition == MouseTransition::Ignore {
            return NativePointerTranslation::Ignored;
        }
        let pressed = native_input(device.pointer, event, record, routes, resolve_work_area);
        if transition == MouseTransition::CancelThenPress {
            // The same callback owns both edges, so core admits them as one batch.
            NativePointerTranslation::Restart {
                cancelled: native_input(
                    device.pointer,
                    NativePointerEvent::StreamCancelled(
                        PointerCancelReason::ExplicitPlatformCancellation,
                    ),
                    record,
                    routes,
                    resolve_work_area,
                ),
                pressed,
            }
        } else {
            NativePointerTranslation::Input(pressed)
        }
    }
}

fn native_input(
    pointer: PointerId,
    event: NativePointerEvent,
    record: &NativeWindowEventRecord<'_>,
    routes: NativePointerRoutes,
    resolve_work_area: &mut impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
) -> NativePointerInput {
    let delivery = routes.delivery().owner();
    let capture = routes.capture().owner();
    let mut desktop_location = || {
        let position = pointer_facts(record.event()).and_then(|facts| facts.desktop_position);
        native_desktop_location(position, routes.hover().hover(), resolve_work_area)
    };
    match record.pointer_location() {
        CapturedNativePointerLocation::Desktop => {
            NativePointerInput::new(pointer, event, desktop_location(), delivery, capture)
        }
        CapturedNativePointerLocation::NativeLocal(location) => {
            NativePointerInput::new_local(pointer, event, location, delivery, capture)
        }
        CapturedNativePointerLocation::LocalToDesktop(sample) => NativePointerInput::new_handoff(
            pointer,
            event,
            NativeLocalToDesktopHandoff::new(sample, desktop_location()),
            delivery,
            capture,
        ),
    }
}

pub(crate) fn native_desktop_location(
    desktop_position: Option<winit::dpi::PhysicalPosition<f64>>,
    hover: NativePointerHover,
    resolve_work_area: &mut impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
) -> NativeDesktopPointerLocation {
    let position = native_position(desktop_position);
    NativeDesktopPointerLocation::new(
        position,
        hover,
        native_work_area(position, hover, resolve_work_area),
    )
}

fn exact_delivery_binding(route: NativePointerRouteSnapshot) -> Option<NativeWindowBinding> {
    match route {
        NativePointerRouteSnapshot::Dock(binding) => Some(binding),
        NativePointerRouteSnapshot::Unknown
        | NativePointerRouteSnapshot::None
        | NativePointerRouteSnapshot::Foreign => None,
    }
}

fn native_work_area(
    position: NativeDesktopPosition,
    hover: NativePointerHover,
    resolve: &mut impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
) -> Option<NativeWorkAreaBinding> {
    match (position, hover) {
        (NativeDesktopPosition::Exact(point), NativePointerHover::OutsideAll) => resolve(point),
        _ => None,
    }
}

fn native_position(position: Option<winit::dpi::PhysicalPosition<f64>>) -> NativeDesktopPosition {
    position
        .and_then(|position| PhysicalPoint::new(position.x, position.y).ok())
        .map_or(NativeDesktopPosition::Unknown, NativeDesktopPosition::Exact)
}

fn native_button(button: MouseButton) -> PointerButton {
    match button {
        MouseButton::Left => PointerButton::Primary,
        MouseButton::Right => PointerButton::Secondary,
        MouseButton::Middle => PointerButton::Middle,
        MouseButton::Back => PointerButton::Other(u16::MAX - 1),
        MouseButton::Forward => PointerButton::Other(u16::MAX),
        MouseButton::Other(button) => PointerButton::Other(button),
    }
}

pub(crate) fn egui_modifiers(modifiers: winit::keyboard::ModifiersState) -> egui::Modifiers {
    egui::Modifiers {
        alt: modifiers.alt_key(),
        ctrl: modifiers.control_key(),
        shift: modifiers.shift_key(),
        mac_cmd: cfg!(target_os = "macos") && modifiers.super_key(),
        command: if cfg!(target_os = "macos") {
            modifiers.super_key()
        } else {
            modifiers.control_key()
        },
    }
}

fn key_from_event(event: &winit::event::KeyEvent) -> Option<egui::Key> {
    let logical = match &event.logical_key {
        Key::Named(NamedKey::Escape) => Some(egui::Key::Escape),
        Key::Named(NamedKey::LaunchApplication1) => Some(egui::Key::LaunchApp1),
        Key::Named(NamedKey::LaunchApplication2) => Some(egui::Key::LaunchApp2),
        Key::Named(NamedKey::Standby) => Some(egui::Key::Sleep),
        Key::Named(named) => egui::Key::from_name(&format!("{named:?}")),
        Key::Character(text) => egui::Key::from_name(text),
        _ => None,
    };
    logical.or_else(|| {
        let PhysicalKey::Code(code) = event.physical_key else {
            return None;
        };
        match code {
            winit::keyboard::KeyCode::Quote => Some(egui::Key::Quote),
            _ => egui::Key::from_name(&format!("{code:?}")),
        }
    })
}

#[cfg(test)]
mod tests;
