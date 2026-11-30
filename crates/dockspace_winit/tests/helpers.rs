use std::collections::HashSet;
use std::time::{Duration, Instant};

use backend::dpi::{PhysicalPosition, PhysicalSize};
use backend::event::{DeviceId, ElementState, MouseButton, WindowEvent};
use backend::event_loop::ControlFlow;
use backend::keyboard::ModifiersState;
use dockspace::geometry::{GeometryError, LogicalPoint, PhysicalPoint, ScaleFactor};
use dockspace::runtime::pointer::{HostPointerEvent, PointerButton, PointerCancelReason};
use dockspace_winit::{
    MouseInput, MultiWindowRepaintScheduler, RepaintScheduler, SurfaceCoordinates, backend,
    map_mouse_button,
};

#[test]
fn repaint_requests_keep_the_earliest_deadline() {
    let now = Instant::now();
    let early = now + Duration::from_millis(5);
    let late = now + Duration::from_millis(20);
    let mut scheduler = RepaintScheduler::default();
    scheduler.request(late);
    scheduler.request(early);
    scheduler.request(late);
    assert_eq!(scheduler.deadline(), Some(early));
    assert!(!scheduler.take_due(now));
    assert!(scheduler.take_due(early));
    assert!(
        !scheduler.take_due(late),
        "an old timer cannot request another repaint"
    );
    assert_eq!(scheduler.deadline(), None);
}

#[test]
fn immediate_frames_preserve_future_repaint_requests() {
    let now = Instant::now();
    let future = now + Duration::from_secs(1);
    let mut scheduler = RepaintScheduler::default();
    scheduler.request(future);
    scheduler.frame_started(now);
    assert_eq!(scheduler.deadline(), Some(future));
    scheduler.frame_started(future);
    assert_eq!(scheduler.deadline(), None);
    assert!(!scheduler.take_due(future));
}

#[test]
fn late_repaint_delivery_uses_the_original_absolute_deadline() {
    let requested = Instant::now();
    let deadline = requested + Duration::from_millis(5);
    let delivered = requested + Duration::from_millis(25);
    let mut scheduler = RepaintScheduler::default();
    scheduler.request(deadline);
    assert!(scheduler.take_due(delivered));
}

#[test]
fn recovery_pacing_coalesces_immediate_requests_without_postponing_retry() {
    let now = Instant::now();
    let retry = now + Duration::from_millis(250);
    let mut repaint = RepaintScheduler::default();
    repaint.request(now);
    repaint.defer_until(retry);
    for millis in [0, 20, 100, 249] {
        let arrival = now + Duration::from_millis(millis);
        repaint.request(arrival);
        assert!(repaint.is_deferred(arrival));
        assert_eq!(repaint.deadline(), Some(retry));
        assert!(!repaint.take_due(arrival));
    }
    assert!(!repaint.is_deferred(retry));
    assert!(repaint.take_due(retry));
    assert!(!repaint.take_due(retry));
    assert_eq!(
        repaint.deadline(),
        None,
        "no polling without another request"
    );
}

#[test]
fn native_input_can_present_before_retry_and_restore_immediate_repaints() {
    let now = Instant::now();
    let mut repaint = RepaintScheduler::default();
    repaint.defer_until(now + Duration::from_millis(250));
    assert!(repaint.is_deferred(now));
    repaint.frame_started(now);
    repaint.resume();
    assert!(!repaint.is_deferred(now));
    repaint.request(now);
    assert!(repaint.take_due(now));
}

#[test]
fn recovery_does_not_accelerate_a_later_application_timer() {
    let now = Instant::now();
    let later = now + Duration::from_secs(1);
    let mut repaint = RepaintScheduler::default();
    repaint.request(later);
    repaint.defer_until(now + Duration::from_millis(250));
    assert_eq!(repaint.deadline(), Some(later));
    assert!(!repaint.take_due(now + Duration::from_millis(250)));
    assert!(repaint.take_due(later));
}

#[test]
fn multi_window_deadline_considers_recovery_per_window() {
    let now = Instant::now();
    let early = now + Duration::from_millis(5);
    let retry = now + Duration::from_millis(20);
    let mut scheduler = MultiWindowRepaintScheduler::default();
    scheduler.for_window(1).request(now);
    scheduler.for_window(1).defer_until(retry);
    scheduler.for_window(2).request(early);
    scheduler.for_window(3).request(early);

    assert_eq!(scheduler.control_flow(), ControlFlow::WaitUntil(early));
    assert_eq!(scheduler.take_due(now).count(), 0);
    assert_eq!(
        scheduler.take_due(early).collect::<HashSet<_>>(),
        HashSet::from([2, 3])
    );
    assert_eq!(scheduler.control_flow(), ControlFlow::WaitUntil(retry));
    assert_eq!(scheduler.take_due(retry).collect::<Vec<_>>(), [1]);
    assert_eq!(scheduler.control_flow(), ControlFlow::Wait);

    scheduler.for_window(3).request(retry);
    scheduler.remove(3);
    assert_eq!(scheduler.control_flow(), ControlFlow::Wait);
}

#[test]
fn coordinates_apply_client_offsets_and_surface_scales() {
    let origin = PhysicalPoint::new(100.0, 50.0).unwrap();
    for scale in [0.5, 1.0, 1.25, 2.0] {
        let coordinates = SurfaceCoordinates::new(origin, ScaleFactor::new(scale).unwrap());
        assert_eq!(
            coordinates.to_surface(PhysicalPosition::new(
                100.0 + 24.0 * scale,
                50.0 - 8.0 * scale
            )),
            Ok(LogicalPoint::new(24.0, -8.0).unwrap())
        );
    }
}

#[test]
fn coordinates_reject_non_finite_input_and_conversion_overflow() {
    let zero = PhysicalPoint::new(0.0, 0.0).unwrap();
    let normal = SurfaceCoordinates::new(zero, ScaleFactor::new(1.0).unwrap());
    let subtraction_overflow = SurfaceCoordinates::new(
        PhysicalPoint::new(-f64::MAX, 0.0).unwrap(),
        ScaleFactor::new(1.0).unwrap(),
    );
    let division_overflow =
        SurfaceCoordinates::new(zero, ScaleFactor::new(f64::MIN_POSITIVE).unwrap());
    for result in [
        normal.to_surface(PhysicalPosition::new(f64::NAN, 0.0)),
        normal.to_surface(PhysicalPosition::new(0.0, f64::INFINITY)),
        subtraction_overflow.to_surface(PhysicalPosition::new(f64::MAX, 0.0)),
        division_overflow.to_surface(PhysicalPosition::new(f64::MAX, 0.0)),
    ] {
        assert!(matches!(result, Err(GeometryError::NonFinite { .. })));
    }
}

fn moved(position: PhysicalPosition<f64>) -> WindowEvent {
    WindowEvent::CursorMoved {
        device_id: DeviceId::dummy(),
        position,
    }
}

fn button(state: ElementState) -> WindowEvent {
    WindowEvent::MouseInput {
        device_id: DeviceId::dummy(),
        state,
        button: MouseButton::Left,
    }
}

#[test]
fn mouse_buttons_retain_cursor_and_ordered_modifiers() {
    let mut mouse = MouseInput::default();
    let position = PhysicalPosition::new(30.0, 40.0);
    assert!(
        mouse
            .on_window_event(&WindowEvent::ModifiersChanged(ModifiersState::SHIFT.into()))
            .is_none()
    );
    let motion = mouse.on_window_event(&moved(position)).unwrap();
    assert_eq!(mouse.modifiers(), ModifiersState::SHIFT);
    assert_eq!(motion.event, HostPointerEvent::Moved);
    assert_eq!(motion.position, Some(position));
    assert_eq!(motion.modifiers, ModifiersState::SHIFT);
    let pressed = mouse
        .on_window_event(&button(ElementState::Pressed))
        .unwrap();
    assert_eq!(
        pressed.event,
        HostPointerEvent::ButtonPressed(PointerButton::Primary)
    );
    assert_eq!(pressed.position, Some(position));
    assert_eq!(pressed.modifiers, ModifiersState::SHIFT);
    let released = mouse
        .on_window_event(&button(ElementState::Released))
        .unwrap();
    assert_eq!(
        released.event,
        HostPointerEvent::ButtonReleased(PointerButton::Primary)
    );
}

#[test]
fn cursor_departure_invalidates_hover_without_cancelling_drag() {
    let mut mouse = MouseInput::default();
    let _ = mouse.on_window_event(&moved(PhysicalPosition::new(30.0, 40.0)));
    let _ = mouse.on_window_event(&button(ElementState::Pressed));
    let _ = mouse.on_window_event(&WindowEvent::ModifiersChanged(ModifiersState::SHIFT.into()));
    let left = WindowEvent::CursorLeft {
        device_id: DeviceId::dummy(),
    };
    let invalidated = mouse.on_window_event(&left).unwrap();
    assert_eq!(invalidated.event, HostPointerEvent::Moved);
    assert_eq!(invalidated.position, None);
    assert_eq!(invalidated.modifiers, ModifiersState::SHIFT);
    assert!(
        mouse.on_window_event(&left).is_none(),
        "an already unknown position does not emit a second invalidation"
    );
    let released = mouse
        .on_window_event(&button(ElementState::Released))
        .unwrap();
    assert_eq!(
        released.event,
        HostPointerEvent::ButtonReleased(PointerButton::Primary)
    );
    assert_eq!(released.position, None);
    assert_eq!(released.modifiers, ModifiersState::SHIFT);
}

#[test]
fn geometry_changes_cannot_reuse_old_cursor_for_button_receivers() {
    let coordinates = SurfaceCoordinates::new(
        PhysicalPoint::new(0.0, 0.0).unwrap(),
        ScaleFactor::new(2.0).unwrap(),
    );
    for event in [
        WindowEvent::Resized(PhysicalSize::new(800, 600)),
        WindowEvent::Moved(PhysicalPosition::new(100, 80)),
    ] {
        let mut mouse = MouseInput::default();
        let _ = mouse.on_window_event(&moved(PhysicalPosition::new(30.0, 40.0)));
        let _ = mouse.on_window_event(&WindowEvent::ModifiersChanged(
            ModifiersState::CONTROL.into(),
        ));
        let invalidated = mouse.on_window_event(&event).unwrap();
        assert_eq!(invalidated.event, HostPointerEvent::Moved);
        assert_eq!(invalidated.modifiers, ModifiersState::CONTROL);
        assert_eq!(invalidated.logical_position(coordinates), Ok(None));
        assert!(mouse.on_window_event(&event).is_none());
        for state in [ElementState::Pressed, ElementState::Released] {
            let sample = mouse.on_window_event(&button(state)).unwrap();
            assert_eq!(
                sample.logical_position(coordinates),
                Ok(None),
                "{event:?} cannot rebind the old point to a new receiver"
            );
        }
        let _ = mouse.on_window_event(&moved(PhysicalPosition::new(60.0, 80.0)));
        let pressed = mouse
            .on_window_event(&button(ElementState::Pressed))
            .unwrap();
        assert_eq!(
            pressed.logical_position(coordinates),
            Ok(Some(LogicalPoint::new(30.0, 40.0).unwrap()))
        );
    }
}

#[test]
fn explicit_coordinate_invalidation_is_idempotent_and_preserves_modifiers() {
    let mut mouse = MouseInput::default();
    assert!(mouse.invalidate_position().is_none());
    let _ = mouse.on_window_event(&WindowEvent::ModifiersChanged(ModifiersState::ALT.into()));
    assert!(mouse.invalidate_position().is_none());
    let _ = mouse.on_window_event(&moved(PhysicalPosition::new(30.0, 40.0)));

    let invalidated = mouse.invalidate_position().unwrap();
    assert_eq!(invalidated.event, HostPointerEvent::Moved);
    assert_eq!(invalidated.position, None);
    assert_eq!(invalidated.modifiers, ModifiersState::ALT);
    assert!(mouse.invalidate_position().is_none());
    let pressed = mouse
        .on_window_event(&button(ElementState::Pressed))
        .unwrap();
    assert_eq!(pressed.position, None);

    let position = PhysicalPosition::new(60.0, 80.0);
    let motion = mouse.on_window_event(&moved(position)).unwrap();
    assert_eq!(motion.position, Some(position));
    assert_eq!(motion.modifiers, ModifiersState::ALT);
    assert!(mouse.invalidate_position().is_some());
}

#[test]
fn mouse_button_without_cursor_stays_unknown_after_coordinate_mapping() {
    let mut mouse = MouseInput::default();
    let sample = mouse
        .on_window_event(&button(ElementState::Pressed))
        .unwrap();
    let coordinates = SurfaceCoordinates::new(
        PhysicalPoint::new(0.0, 0.0).unwrap(),
        ScaleFactor::new(2.0).unwrap(),
    );
    assert_eq!(sample.logical_position(coordinates), Ok(None));
    let _ = mouse.on_window_event(&moved(PhysicalPosition::new(30.0, 40.0)));
    let sample = mouse
        .on_window_event(&button(ElementState::Pressed))
        .unwrap();
    assert_eq!(
        sample.logical_position(coordinates),
        Ok(Some(LogicalPoint::new(15.0, 20.0).unwrap()))
    );
}

#[test]
fn focus_loss_and_window_retirement_cancel_for_distinct_reasons() {
    for (event, reason) in [
        (
            WindowEvent::Focused(false),
            PointerCancelReason::ExplicitPlatformCancellation,
        ),
        (WindowEvent::Destroyed, PointerCancelReason::BindingRetired),
    ] {
        let mut mouse = MouseInput::default();
        let _ = mouse.on_window_event(&moved(PhysicalPosition::new(30.0, 40.0)));
        let _ = mouse.on_window_event(&WindowEvent::ModifiersChanged(
            ModifiersState::CONTROL.into(),
        ));
        let cancelled = mouse.on_window_event(&event).unwrap();
        assert_eq!(cancelled.event, HostPointerEvent::StreamCancelled(reason));
        assert_eq!(cancelled.position, None);
        assert!(cancelled.modifiers.is_empty());
        assert!(mouse.invalidate_position().is_none());
        let later = mouse
            .on_window_event(&button(ElementState::Pressed))
            .unwrap();
        assert_eq!(later.position, None);
        assert!(later.modifiers.is_empty());
    }
}

#[test]
fn mouse_button_mapping_preserves_standard_and_extra_buttons() {
    for (source, target) in [
        (MouseButton::Left, PointerButton::Primary),
        (MouseButton::Right, PointerButton::Secondary),
        (MouseButton::Middle, PointerButton::Middle),
        (MouseButton::Back, PointerButton::Other(4)),
        (MouseButton::Forward, PointerButton::Other(5)),
        (MouseButton::Other(42), PointerButton::Other(42)),
    ] {
        assert_eq!(map_mouse_button(source), target);
    }
}
