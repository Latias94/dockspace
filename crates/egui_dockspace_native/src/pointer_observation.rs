//! Fresh pointer observations for a committed stationary continuation.

use std::time::Duration;

use dockspace::geometry::PhysicalPoint;
use dockspace::runtime::{
    native::{
        NativePointerCaptureRequest, NativePointerContinuation, NativePointerEvent,
        NativePointerInput, NativeWorkAreaBinding,
    },
    pointer::{PointerContinuationToken, PointerDeviceKind, PointerEventMetadata, PointerId},
};
use winit::event::{DeviceId, PointerEventFacts, PointerPressToken, PointerWindowRoute};
use winit::event_loop::ActiveEventLoop;
use winit::window::WindowId;

use crate::event::NativePointerRouteSnapshot;
use crate::pointer_capture::NativePointerCapture;
use crate::pointer_event::{
    NativePointerContext, NativePointerTranslator, native_desktop_location,
};

#[derive(Debug, Default)]
pub(crate) struct NativeStationaryPointer {
    attempted: Option<(PointerContinuationToken, bool)>,
}

impl NativeStationaryPointer {
    pub(crate) fn next_sample(
        &self,
        continuation: NativePointerContinuation,
        translator: &NativePointerTranslator,
        capture: &NativePointerCapture,
        request: Option<NativePointerCaptureRequest>,
    ) -> Option<(NativePointerEvent, Duration)> {
        let (_, Some(_)) = translator.mouse_press_for_pointer(continuation.pointer())? else {
            return None;
        };
        if continuation.local_coordinates().is_some()
            || capture.next_deadline().is_some()
            || !cfg!(any(target_os = "linux", target_os = "macos"))
        {
            return None;
        }
        let acquisition = request
            .filter(|request| {
                request.pointer() == continuation.pointer()
                    && request.source_binding() == continuation.source_binding()
                    && capture.is_acquired(*request)
            })
            .and_then(|_| continuation.capture_acquired_event());
        let token = continuation.token();
        match (self.attempted, acquisition) {
            (Some((attempted, true)), _) if attempted == token => None,
            (_, Some(event)) => Some((event, Duration::ZERO)),
            (Some((attempted, false)), _) if attempted == token => None,
            _ => Some((continuation.event(), continuation.deadline())),
        }
    }

    pub(crate) fn sample<R>(
        &mut self,
        event_loop: &ActiveEventLoop,
        translator: &NativePointerTranslator,
        capture: &NativePointerCapture,
        request: Option<NativePointerCaptureRequest>,
        cx: NativePointerContext<'_, R>,
    ) -> Result<bool, dockspace::runtime::DockspaceRuntimeError> {
        let Some(continuation) = cx.session.native_pointer_continuation() else {
            return Ok(false);
        };
        let Some((event, deadline)) = self.next_sample(continuation, translator, capture, request)
        else {
            return Ok(false);
        };
        if cx.now < deadline {
            return Ok(false);
        }
        let attempted = Some((
            continuation.token(),
            matches!(event, NativePointerEvent::CaptureAcquired(_)),
        ));
        let Some((device, Some(press))) =
            translator.mouse_press_for_pointer(continuation.pointer())
        else {
            return Ok(false);
        };
        let Some(window) = cx.window_id(continuation.source_binding().window()) else {
            self.attempted = attempted;
            return Ok(false);
        };
        let Some((facts, delivery)) = observe_pointer(event_loop, window, device, press) else {
            self.attempted = attempted;
            return Ok(false);
        };
        let input = observation_input(
            continuation.pointer(),
            event,
            cx.now,
            facts,
            delivery,
            |window| cx.binding(window),
            |point| cx.work_areas.binding_at(cx.session, point),
        );
        let input = cx.with_tear_off(input);
        cx.session.record_native_pointer(input)?;
        self.attempted = attempted;
        Ok(true)
    }
}

fn observation_input(
    pointer: PointerId,
    event: NativePointerEvent,
    now: Duration,
    facts: PointerEventFacts,
    delivery: PointerWindowRoute,
    mut resolve: impl FnMut(WindowId) -> Option<dockspace::runtime::native::NativeWindowBinding>,
    mut resolve_work_area: impl FnMut(PhysicalPoint) -> Option<NativeWorkAreaBinding>,
) -> NativePointerInput {
    let hover = NativePointerRouteSnapshot::from_winit(facts.hover, &mut resolve).hover();
    NativePointerInput::new(
        pointer,
        event,
        native_desktop_location(facts.desktop_position, hover, &mut resolve_work_area),
        NativePointerRouteSnapshot::from_winit(delivery, &mut resolve).owner(),
        NativePointerRouteSnapshot::from_winit(facts.capture, &mut resolve).owner(),
    )
    .with_metadata(PointerEventMetadata::new(PointerDeviceKind::Mouse, now))
}

#[cfg(target_os = "linux")]
pub(crate) fn sample_moving_child_motion<R>(
    event_loop: &ActiveEventLoop,
    source: crate::pointer_capture::CaptureSource<'_>,
    pointer: PointerId,
    last: PhysicalPoint,
    cx: &NativePointerContext<'_, R>,
) -> Option<(PhysicalPoint, NativePointerInput)> {
    // Winit's X11 callbacks can coalesce equal client coordinates as the source
    // window moves. The drained native queue lets us recover a changed desktop
    // point with independent proof of the original button, delivery, and capture.
    let (facts, delivery) =
        observe_pointer(event_loop, source.window, source.device, source.press)?;
    let point = moving_child_motion(source.window, last, facts, delivery)?;
    let input = observation_input(
        pointer,
        NativePointerEvent::Moved,
        cx.now,
        facts,
        delivery,
        |window| cx.binding(window),
        |point| cx.work_areas.binding_at(cx.session, point),
    );
    Some((point, cx.with_tear_off(input)))
}

#[cfg(any(target_os = "linux", test))]
fn moving_child_motion(
    source: WindowId,
    last: PhysicalPoint,
    facts: PointerEventFacts,
    delivery: PointerWindowRoute,
) -> Option<PhysicalPoint> {
    if delivery != PointerWindowRoute::Window(source) || facts.capture != delivery {
        return None;
    }
    let position = facts.desktop_position?;
    let point = PhysicalPoint::new(position.x, position.y).ok()?;
    (point != last).then_some(point)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::runtime::native::{
        NativeDesktopPointerLocation, NativeDesktopPosition, NativePointerHover, NativePointerOwner,
    };
    use winit::dpi::PhysicalPosition;

    #[test]
    fn x11_moving_child_requires_changed_desktop_position_and_exact_capture() {
        let source = WindowId::from(13);
        let route = PointerWindowRoute::Window(source);
        let last = PhysicalPoint::new(288.0, 537.0).unwrap();
        let facts = PointerEventFacts {
            surface_position: Some(PhysicalPosition::new(-58.0, 12.0)),
            desktop_position: Some(PhysicalPosition::new(192.0, 537.0)),
            capture: route,
            ..Default::default()
        };
        let point = PhysicalPoint::new(192.0, 537.0).unwrap();
        assert_eq!(moving_child_motion(source, last, facts, route), Some(point));
        assert_eq!(moving_child_motion(source, point, facts, route), None);
        assert_eq!(
            moving_child_motion(source, last, facts, PointerWindowRoute::Unknown),
            None
        );
        assert_eq!(
            moving_child_motion(
                source,
                last,
                PointerEventFacts {
                    capture: PointerWindowRoute::Foreign,
                    ..facts
                },
                route,
            ),
            None
        );
    }

    #[test]
    fn stationary_observations_keep_foreign_and_unknown_routes_independent() {
        let point = PhysicalPoint::new(-200.75, 300.5).unwrap();
        let pointer = PointerId::new(3);
        let now = Duration::from_millis(400);
        let input = observation_input(
            pointer,
            NativePointerEvent::Moved,
            now,
            PointerEventFacts {
                desktop_position: Some(PhysicalPosition::new(point.x(), point.y())),
                hover: PointerWindowRoute::Foreign,
                capture: PointerWindowRoute::Window(WindowId::from(91)),
                ..Default::default()
            },
            PointerWindowRoute::Unknown,
            |_| None,
            |_| panic!("foreign observations have no work-area route"),
        );
        assert_eq!(
            input,
            NativePointerInput::new(
                pointer,
                NativePointerEvent::Moved,
                NativeDesktopPointerLocation::new(
                    NativeDesktopPosition::Exact(point),
                    NativePointerHover::Foreign,
                    None
                ),
                NativePointerOwner::Unknown,
                NativePointerOwner::Unknown,
            )
            .with_metadata(PointerEventMetadata::new(PointerDeviceKind::Mouse, now))
        );
    }
}

fn observe_pointer(
    _event_loop: &ActiveEventLoop,
    _window: WindowId,
    _device: DeviceId,
    _press: &PointerPressToken,
) -> Option<(PointerEventFacts, PointerWindowRoute)> {
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::{ActiveEventLoopExtX11 as _, X11PointerObservation};
        match _event_loop.observe_pointer(_window, _device, Some(_press)) {
            X11PointerObservation::Observed { facts, delivery } => Some((facts, delivery)),
            X11PointerObservation::Unavailable | X11PointerObservation::Unsupported => None,
        }
    }
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActiveEventLoopExtMacOS as _, MacOSPointerObservation};
        match _event_loop.observe_pointer(_window, _device, Some(_press)) {
            MacOSPointerObservation::Observed { facts, delivery } => Some((facts, delivery)),
            MacOSPointerObservation::Unavailable | MacOSPointerObservation::Unsupported => None,
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    None
}
