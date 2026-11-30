use std::rc::Rc;

use dockspace::{
    model::{DockspaceLayout, DockspaceNode, ItemId},
    runtime::{
        DockspaceSession,
        native::{
            HostWindowToken, NativeHostCapabilities, NativeHostCapability, NativePointerRoster,
        },
        paint::SurfaceUnavailableReason,
        pointer::{
            DockspaceManipulationCancelReason, DockspaceManipulationDelivery,
            DockspaceManipulationRejection, DockspaceManipulationStatus,
        },
    },
};

use super::{
    Instant, MultiWindowRepaintScheduler, NativeWindowBinding, PhysicalRect, ProvisionalHandoff,
    SurfaceId, SurfacePresentationResult, WindowId, cancelled_child_bounds, child_preview_position,
    handle_drag_platform_output, take_destroyed_provisional, take_stopped_drag_visuals,
};

#[test]
fn dock_preview_keeps_the_existing_child_at_its_last_native_position() {
    let outside = PhysicalRect::new(560.0, 90.0, 400.0, 300.0).unwrap();
    assert_eq!(child_preview_position(Some(outside), None), Some(outside));
    assert_eq!(child_preview_position(None, Some(outside)), None);
    assert_eq!(child_preview_position(Some(outside), Some(outside)), None);
}

#[test]
fn committed_cancellation_or_rejection_restores_the_exact_origin() {
    let original = PhysicalRect::new(-140.0, 170.0, 440.0, 320.0).unwrap();
    for terminal in [
        DockspaceManipulationStatus::Cancelled(
            DockspaceManipulationCancelReason::ExplicitCancellation,
        ),
        DockspaceManipulationStatus::Rejected(
            DockspaceManipulationRejection::PresentationUnavailable,
        ),
    ] {
        assert_eq!(
            cancelled_child_bounds(Some(terminal), original),
            Some(original)
        );
    }
}

#[test]
fn delivery_and_unexplained_retirement_do_not_restore_the_old_window() {
    let original = PhysicalRect::new(-140.0, 170.0, 440.0, 320.0).unwrap();
    for terminal in [
        None,
        Some(DockspaceManipulationStatus::Delivered(
            DockspaceManipulationDelivery::Dock,
        )),
        Some(DockspaceManipulationStatus::Delivered(
            DockspaceManipulationDelivery::Native,
        )),
    ] {
        assert_eq!(cancelled_child_bounds(terminal, original), None);
    }
}

#[test]
fn hidden_prepaint_dispatches_platform_output_and_gates_the_accessibility_tree_on_presentation() {
    for (terminal, presented) in [
        (SurfacePresentationResult::Presented, true),
        (SurfacePresentationResult::Dropped, false),
    ] {
        let context = egui::Context::default();
        context.enable_accesskit();
        let mut output = context.run_ui(egui::RawInput::default(), |ui| {
            ui.label("Preview");
            ui.ctx().copy_text("Preview".to_owned());
        });
        output.textures_delta.clear();
        assert!(output.platform_output.accesskit_update.is_some());

        let mut received = None;
        handle_drag_platform_output(terminal, output.platform_output, |output| {
            received = Some(output);
        });
        let received = received.expect("the platform received the frame's output");
        assert_eq!(received.accesskit_update.is_some(), presented);
        assert!(received.commands.iter().any(|command| {
            matches!(command, egui::OutputCommand::CopyText(text) if text == "Preview")
        }));
    }
}

fn native_binding(window: u64) -> NativeWindowBinding {
    let layout = DockspaceLayout::single(DockspaceNode::central_tabs([ItemId::new(1)])).unwrap();
    let mut session = DockspaceSession::from_layout(layout, Default::default()).unwrap();
    session
        .enable_managed_native_host(NativePointerRoster::Exact(Vec::new()))
        .unwrap();
    session
        .configure_managed_native_capabilities(
            NativeHostCapabilities::none_supported()
                .with(NativeHostCapability::AuthoritativeInventory),
        )
        .unwrap();
    session
        .register_native_root(SurfaceId::new(1), HostWindowToken::new(window))
        .unwrap();
    let mut frame = session.begin_native_host_frame(|_| unreachable!()).unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap().native_bindings()[0].window()
}

#[test]
fn a_second_x11_drag_owns_the_active_slot_while_the_first_handoff_waits() {
    let first = Rc::new(WindowId::from(11));
    let first_lifetime = Rc::downgrade(&first);
    let second = Rc::new(WindowId::from(12));
    let first_binding = native_binding(21);
    let unrelated_binding = native_binding(21);
    assert_ne!(first_binding, unrelated_binding);
    let mut active = Some(first);
    let mut handoffs = Vec::new();

    ProvisionalHandoff::accept(
        &mut active,
        &mut handoffs,
        first_binding,
        |window| **window == WindowId::from(11),
        |window| window,
    );
    assert!(active.replace(Rc::clone(&second)).is_none());
    assert!(first_lifetime.upgrade().is_some());
    assert!(ProvisionalHandoff::take(&mut handoffs, unrelated_binding).is_none());
    assert!(first_lifetime.upgrade().is_some());

    drop(ProvisionalHandoff::take(&mut handoffs, first_binding).unwrap());
    assert!(first_lifetime.upgrade().is_none());
    assert!(Rc::ptr_eq(active.as_ref().unwrap(), &second));
}

#[test]
fn destroying_the_active_provisional_releases_its_slot_and_wakes_its_source_window() {
    let preview = WindowId::from(11);
    let source = WindowId::from(12);
    let other = WindowId::from(13);
    let surface = SurfaceId::new(15);
    let resource = Rc::new((preview, surface));
    let lifetime = Rc::downgrade(&resource);
    let mut active = Some(resource);
    let mut repaint = MultiWindowRepaintScheduler::default();
    repaint.for_window(preview).request(Instant::now());

    assert!(
        take_destroyed_provisional(
            &mut active,
            other,
            &mut repaint,
            |window| window.0,
            |_| panic!("an unrelated destroy must not resolve the source window"),
        )
        .is_none()
    );
    assert!(lifetime.upgrade().is_some());

    let released = take_destroyed_provisional(
        &mut active,
        preview,
        &mut repaint,
        |window| window.0,
        |window| {
            assert_eq!(window.1, surface);
            Some(source)
        },
    );
    assert!(released.is_some());
    assert!(active.is_none());
    drop(released);
    assert!(lifetime.upgrade().is_none());
    assert_eq!(
        repaint.take_due(Instant::now()).collect::<Vec<_>>(),
        [source]
    );
}

#[test]
fn stopping_releases_the_active_preview_the_handoff_and_moving_child_state() {
    let pending = Rc::new(WindowId::from(11));
    let pending_lifetime = Rc::downgrade(&pending);
    let mut active = Some(pending);
    let mut handoffs = Vec::new();
    ProvisionalHandoff::accept(
        &mut active,
        &mut handoffs,
        native_binding(21),
        |_| true,
        |window| window,
    );
    let preview = Rc::new(WindowId::from(12));
    let preview_lifetime = Rc::downgrade(&preview);
    assert!(active.replace(preview).is_none());
    let moving = Rc::new(WindowId::from(13));
    let moving_lifetime = Rc::downgrade(&moving);
    let mut moving_children = vec![moving];

    let (preview, overlays) =
        take_stopped_drag_visuals(&mut active, &mut handoffs, &mut moving_children);
    assert!(active.is_none());
    assert!(handoffs.is_empty());
    assert!(moving_lifetime.upgrade().is_none());
    assert!(preview.is_some());
    assert_eq!(overlays.len(), 1);
    drop((preview, overlays));
    assert!(preview_lifetime.upgrade().is_none());
    assert!(pending_lifetime.upgrade().is_none());
}
