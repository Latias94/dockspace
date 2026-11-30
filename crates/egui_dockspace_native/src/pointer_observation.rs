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

#[cfg(test)]
mod tests {
    use super::*;
    use dockspace::runtime::native::{
        NativeDesktopPointerLocation, NativeDesktopPosition, NativePointerHover, NativePointerOwner,
    };
    use winit::dpi::PhysicalPosition;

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
