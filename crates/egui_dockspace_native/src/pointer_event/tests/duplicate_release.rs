//! Completed buttons retain their own tail gate without inventing press state.

use std::num::NonZeroUsize;

use super::*;
use dockspace::model::{
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, ItemId, RootId,
    SurfaceId,
};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    DockspaceSession,
    native::{
        HostWindowToken, NativeInputStorageLimit, NativePointerRoster, NativePointerState,
        NativeSurfaceBinding,
    },
    paint::SurfaceUnavailableReason,
};
use winit::event::{PointerEventFacts, PointerWindowRoute};
use winit::window::WindowId;

fn record(
    _ordinal: u64,
    binding: Option<NativeSurfaceBinding>,
    button: MouseButton,
    state: ElementState,
) -> NativeWindowEventRecord<'static> {
    NativeWindowEventRecord::for_test(
        WindowEvent::MouseInput {
            device_id: DeviceId::dummy(),
            primary_press: None,
            state,
            button,
            facts: PointerEventFacts::default(),
        },
        binding.map(NativeSurfaceBinding::window),
    )
}

fn expected(event: NativePointerEvent) -> NativePointerTranslation {
    NativePointerTranslation::Input(NativePointerInput::new(
        PointerId::new(1),
        event,
        NativeDesktopPointerLocation::new(
            NativeDesktopPosition::Unknown,
            NativePointerHover::Unknown,
            None,
        ),
        NativePointerOwner::Unknown,
        NativePointerOwner::Unknown,
    ))
}

fn commit(session: &mut DockspaceSession) {
    let mut frame = session.begin_host_frame().unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
}

fn session(
    roster: NativePointerRoster,
    limit: Option<NativeInputStorageLimit>,
) -> (DockspaceSession, NativeSurfaceBinding) {
    let surface = SurfaceId::new(1);
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        surface,
        DockspaceRootLayout::new(
            RootId::new(1),
            DockspaceNode::central_tabs([ItemId::new(1)]),
        ),
    )])
    .unwrap();
    let mut session = DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
    if let Some(limit) = limit {
        session
            .enable_managed_native_host_with_input_storage_limit(roster, limit)
            .unwrap();
    } else {
        session.enable_managed_native_host(roster).unwrap();
    }
    session
        .register_native_root(surface, HostWindowToken::new(11))
        .unwrap();
    commit(&mut session);
    let binding = session
        .native_surface_bindings_for_window(session.native_window_bindings().next().unwrap())
        .next()
        .unwrap();
    (session, binding)
}

#[test]
fn completed_mouse_buttons_ignore_every_late_release_and_accept_a_fresh_press() {
    for (button, native_button) in [
        (MouseButton::Left, PointerButton::Primary),
        (MouseButton::Right, PointerButton::Secondary),
        (MouseButton::Other(7), PointerButton::Other(7)),
    ] {
        let mut translator = NativePointerTranslator::default();
        for cycle in 0..2 {
            assert_eq!(
                translator.translate(&record(1, None, button, ElementState::Pressed), |_| None),
                expected(NativePointerEvent::ButtonPressed(native_button)),
                "cycle {cycle}: a completed press must not become a restart"
            );
            assert_eq!(
                translator.translate(&record(2, None, button, ElementState::Released), |_| None),
                expected(NativePointerEvent::ButtonReleased(native_button))
            );
            for ordinal in 3..=5 {
                assert_eq!(
                    translator.translate(
                        &record(ordinal, None, button, ElementState::Released),
                        |_| None
                    ),
                    NativePointerTranslation::Ignored
                );
            }
        }
    }
}

#[test]
fn the_first_release_of_a_button_held_at_host_enrollment_still_reaches_core() {
    let (mut session, binding) = session(
        NativePointerRoster::Exact(vec![NativePointerState::new(
            PointerId::new(1),
            [PointerButton::Primary],
            NativePointerOwner::None,
        )]),
        None,
    );
    let mut translator = NativePointerTranslator::default();
    let release = record(1, Some(binding), MouseButton::Left, ElementState::Released);
    let NativePointerTranslation::Input(input) = translator.translate(&release, |_| None) else {
        panic!("a release with no local press may settle the exact enrollment roster");
    };
    session.record_native_pointer(input).unwrap();
    commit(&mut session);
    for _ in 0..2 {
        assert_eq!(
            translator.translate(&release, |_| None),
            NativePointerTranslation::Ignored
        );
    }
    for state in [ElementState::Pressed, ElementState::Released] {
        let NativePointerTranslation::Input(input) = translator
            .translate(&record(2, Some(binding), MouseButton::Left, state), |_| {
                None
            })
        else {
            panic!("a new press and its release must remain ordinary input");
        };
        session.record_native_pointer(input).unwrap();
        commit(&mut session);
    }
    assert!(!session.has_pending_native_input());
}

#[test]
fn retired_button_tails_cannot_reacquire_capture_or_revive_a_second_held_button() {
    let (_, binding) = session(NativePointerRoster::Exact(Vec::new()), None);
    let mut translator = NativePointerTranslator::default();
    for button in [MouseButton::Left, MouseButton::Right] {
        assert!(matches!(
            translator.translate(
                &record(1, Some(binding), button, ElementState::Pressed),
                |_| None
            ),
            NativePointerTranslation::Input(_)
        ));
    }
    translator.retire_binding(binding.window());
    for _ in 0..3 {
        for button in [MouseButton::Left, MouseButton::Right] {
            let mut event = record(2, Some(binding), button, ElementState::Released)
                .event()
                .clone();
            let WindowEvent::MouseInput { facts, .. } = &mut event else {
                unreachable!()
            };
            // The ignored callback's capture facts must not become new ownership.
            facts.capture = PointerWindowRoute::Window(WindowId::from(11));
            let late = NativeWindowEventRecord::for_test_with_routes(
                event,
                Some(binding.window()),
                |id| (id == WindowId::from(11)).then_some(binding.window()),
            );
            assert_eq!(
                translator.translate(&late, |_| None),
                NativePointerTranslation::Ignored
            );
        }
        assert!(!translator.references_binding(binding.window()));
    }
    assert!(matches!(
        translator.translate(
            &record(2, Some(binding), MouseButton::Left, ElementState::Pressed),
            |_| None
        ),
        NativePointerTranslation::Input(_)
    ));
    assert!(matches!(
        translator.translate(
            &record(3, Some(binding), MouseButton::Left, ElementState::Released),
            |_| None
        ),
        NativePointerTranslation::Input(_)
    ));
}

#[test]
fn restarting_one_button_ends_other_button_tails_and_preserves_the_next_real_press() {
    let (mut session, binding) = session(NativePointerRoster::Exact(Vec::new()), None);
    let mut translator = NativePointerTranslator::default();
    for (ordinal, button) in [(1, MouseButton::Left), (2, MouseButton::Right)] {
        let NativePointerTranslation::Input(input) = translator.translate(
            &record(ordinal, Some(binding), button, ElementState::Pressed),
            |_| None,
        ) else {
            panic!("each initially released button must have one normal press");
        };
        session.record_native_pointer(input).unwrap();
        commit(&mut session);
    }

    let NativePointerTranslation::Restart { cancelled, pressed } = translator.translate(
        &record(3, Some(binding), MouseButton::Left, ElementState::Pressed),
        |_| None,
    ) else {
        panic!("a new unqualified down must atomically replace the old stream");
    };
    session
        .record_native_pointer_batch([cancelled, pressed])
        .unwrap();
    commit(&mut session);
    let recorded = session.native_input_recorded_count();
    for ordinal in 4..=6 {
        assert_eq!(
            translator.translate(
                &record(
                    ordinal,
                    Some(binding),
                    MouseButton::Right,
                    ElementState::Released
                ),
                |_| None,
            ),
            NativePointerTranslation::Ignored,
            "restarting Primary already ended the predecessor's Secondary button"
        );
    }
    assert_eq!(session.native_input_recorded_count(), recorded);

    for (ordinal, button, state) in [
        (7, MouseButton::Left, ElementState::Released),
        (8, MouseButton::Right, ElementState::Pressed),
        (9, MouseButton::Right, ElementState::Released),
    ] {
        let NativePointerTranslation::Input(input) =
            translator.translate(&record(ordinal, Some(binding), button, state), |_| None)
        else {
            panic!("the current release and the next real button sequence must remain valid");
        };
        session.record_native_pointer(input).unwrap();
        commit(&mut session);
    }
    assert_eq!(session.native_input_recorded_count(), recorded + 3);
    assert_eq!(translator.next_device_identity, 1);
    assert!(!session.has_active_gesture());
    assert!(!session.has_pending_native_input());
}

#[test]
fn synchronous_ingress_orders_modifiers_replacement_and_retirement() {
    let limit = NativeInputStorageLimit::new(NonZeroUsize::new(2).unwrap(), 1024 * 1024);
    let (mut session, binding) = session(NativePointerRoster::Exact(Vec::new()), Some(limit));
    let binding = binding.window();
    let mut windows = NativeWindows::new();
    windows.insert(binding, WindowId::from(11), ()).unwrap();
    let config = DockInputConfig::default();
    let work_areas = NativeWorkAreas::default();
    let mut state = crate::pointer_event::NativePointerState::default();
    let submit = |state: &mut crate::pointer_event::NativePointerState,
                  event: &WindowEvent,
                  session: &mut DockspaceSession| {
        state.record_bound_event(
            binding,
            event,
            ModifiersState::empty(),
            None,
            NativePointerContext {
                windows: &windows,
                session,
                config: &config,
                work_areas: &work_areas,
                provisional: None,
                now: Duration::from_millis(40),
            },
        )
    };

    let before = session.native_input_recorded_count();
    let down = record(1, None, MouseButton::Left, ElementState::Pressed);
    let up = record(2, None, MouseButton::Left, ElementState::Released);
    let modifiers = WindowEvent::ModifiersChanged(ModifiersState::ALT.into());
    assert!(submit(&mut state, down.event(), &mut session).unwrap());
    assert_eq!(
        submit(&mut state, &modifiers, &mut session)
            .unwrap_err()
            .kind(),
        crate::NativeRuntimeErrorKind::OperationConflict
    );
    assert_eq!(session.native_input_recorded_count(), before + 1);
    assert!(!state.modifiers.contains_key(&binding));
    commit(&mut session);

    assert!(submit(&mut state, &modifiers, &mut session).unwrap());
    assert_eq!(session.native_input_recorded_count(), before + 3);
    commit(&mut session);

    assert!(submit(&mut state, down.event(), &mut session).unwrap());
    assert_eq!(session.native_input_recorded_count(), before + 5);
    commit(&mut session);

    state.retire_binding(binding);
    session
        .report_native_input_binding_retired(binding)
        .unwrap();
    let retired = session.native_input_recorded_count();
    assert!(!submit(&mut state, up.event(), &mut session).unwrap());
    assert_eq!(session.native_input_recorded_count(), retired);
}
