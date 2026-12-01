#![cfg(feature = "motion")]

use std::collections::BTreeMap;
use std::time::Duration;

use dockspace::close::CloseDecision;
use dockspace::geometry::{LogicalPoint, LogicalRect, LogicalSize, PhysicalSize, ScaleFactor};
use dockspace::model::{
    DockAnchor, DockEdge, DockFraction, DockPlacement, DockspaceAxis, DockspaceContainedLayout,
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout,
    FloatingPresentationId, ItemId, RootId, SurfaceId,
};
use dockspace::motion::{MotionFrame, MotionMode, MotionPreference, MotionSettings, Transition};
use dockspace::policy::DockPolicy;
use dockspace::runtime::{
    DockspaceHostFrame, DockspaceRuntimeError, DockspaceSession, HostFrameReport, HostInputOutcome,
    HostSurfaceCommitStatus,
    native::{
        HostWindowToken, NativeHostCapabilities, NativeHostCapability, NativePointerRoster,
        NativeReceiverAnswer, NativeSurfaceBinding, NativeWindowFacts, NativeWindowInputState,
        NativeWindowPresentationState, NativeWorkAreaRoster,
    },
    paint::{
        DockspaceReceiverDescriptor, PaintedSurfaceOutput, SurfaceMeasurementAnswer as Answer,
        SurfaceMeasurementRequest as Question, SurfacePaintProgramOperation as Operation,
        SurfacePaintProgramStep as Step, SurfacePresentationResult, SurfaceUnavailableReason,
        TabListMenuMetrics, TabStripControlKind, TabStripControlMetric, TabStripControlMetrics,
        TabStripControlPlacement, TabStripMetrics, UniformSurfaceMetrics,
    },
    pointer::{
        DockspaceManipulationStatus, HostPointerCapture, HostPointerEvent, HostPointerInput,
        HostPointerReceiverFacts, HostPointerRoute, PointerButton, PointerDeviceKind,
        PointerEventMetadata, PointerId,
    },
};

const SURFACE: SurfaceId = SurfaceId::new(1);
const ROOT: RootId = RootId::new(1);
const A: ItemId = ItemId::new(1);
const B: ItemId = ItemId::new(2);
const C: ItemId = ItemId::new(3);

fn metrics() -> UniformSurfaceMetrics {
    UniformSurfaceMetrics::new(
        LogicalRect::new(0.0, 0.0, 960.0, 600.0).unwrap(),
        LogicalSize::new(40.0, 30.0).unwrap(),
        80.0,
    )
    .unwrap()
}

fn motion(now: u64) -> MotionFrame {
    MotionFrame {
        now: Duration::from_millis(now),
        settings: MotionSettings::default(),
        preference: MotionPreference::Full,
    }
}

struct Sample {
    panes: BTreeMap<ItemId, LogicalRect>,
    receivers: BTreeMap<ItemId, DockspaceReceiverDescriptor>,
    partition: bool,
    splitters: usize,
    splitter_receivers: Vec<(DockspaceReceiverDescriptor, LogicalRect)>,
    tab_offsets: Vec<f64>,
}

fn paint(session: &mut DockspaceSession, motion: MotionFrame) -> (Sample, PaintedSurfaceOutput) {
    let mut frame = session.begin_host_frame().unwrap();
    frame.set_motion(motion).unwrap();
    frame.measure_surface(SURFACE, metrics()).unwrap();
    paint_measured(frame)
}

fn paint_measured(mut frame: DockspaceHostFrame<'_>) -> (Sample, PaintedSurfaceOutput) {
    let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
    let mut sample = Sample {
        panes: BTreeMap::new(),
        receivers: BTreeMap::new(),
        partition: plan.partition_available(ROOT),
        splitters: 0,
        splitter_receivers: Vec::new(),
        tab_offsets: Vec::new(),
    };
    plan.visit_surface_program(|step| {
        match step {
            Step::Operation {
                operation: Operation::Pane(pane),
                ..
            } => {
                sample
                    .panes
                    .insert(pane.item(), pane.content_geometry().clip());
                sample
                    .receivers
                    .insert(pane.item(), plan.receiver_for_pane(pane).unwrap());
            }
            Step::Operation {
                operation: Operation::TabBar(bar),
                ..
            } => {
                sample.tab_offsets.push(bar.scroll_offset());
            }
            Step::Operation {
                operation: Operation::Splitter(splitter),
                ..
            } => {
                let receiver = plan.receiver_for_splitter(splitter).unwrap();
                sample
                    .splitter_receivers
                    .push((receiver, splitter.draw_bounds()));
                sample.splitters += 1;
            }
            _ => {}
        }
        Ok::<(), ()>(())
    })
    .unwrap();
    let receipt = plan.execute_surface_program(|_| Ok::<(), ()>(())).unwrap();
    frame.confirm_surface_painted(receipt).unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    let mut report = frame.commit().unwrap();
    (sample, report.take_painted_outputs().pop().unwrap())
}

fn settle(session: &mut DockspaceSession) {
    let mut frame = session.begin_host_frame().unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    frame.commit().unwrap();
}

fn present(session: &mut DockspaceSession, output: PaintedSurfaceOutput) {
    session
        .report_surface_presentation(output, SurfacePresentationResult::Presented)
        .unwrap();
    settle(session);
}

fn split_layout() -> DockspaceLayout {
    let content = DockspaceNode::equal_split(
        DockspaceAxis::Horizontal,
        [A, B, C].map(|item| DockspaceNode::tabs([item])),
    )
    .unwrap();
    DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(ROOT, content),
    )])
    .unwrap()
}

fn fixture() -> (DockspaceSession, Sample) {
    let mut session = DockspaceSession::from_layout(split_layout(), DockPolicy::default()).unwrap();
    let (before, output) = paint(&mut session, motion(0));
    present(&mut session, output);
    (session, before)
}

fn dock(session: &mut DockspaceSession, item: ItemId, after: ItemId) {
    let mut frame = session.begin_host_frame().unwrap();
    frame
        .dock_item_current(item, DockPlacement::After(after))
        .unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    assert!(frame.commit().unwrap().workspace_changed());
}

#[test]
fn independent_host_uses_core_sampled_geometry_and_restores_structural_receivers() {
    let (mut session, before) = fixture();
    dock(&mut session, C, A);
    let (start, output) = paint(&mut session, motion(1000));
    assert_eq!(start.panes[&B], before.panes[&B]);
    assert!(!start.partition);
    assert_eq!(start.splitters, 0);
    present(&mut session, output);
    let (middle, output) = paint(&mut session, motion(1050));
    assert_ne!(middle.panes[&B], before.panes[&B]);
    assert!(!middle.partition);
    assert!(session.surface_motion_is_active(SURFACE));
    present(&mut session, output);
    let (end, output) = paint(&mut session, motion(6000));
    assert!(end.partition);
    assert_eq!(end.splitters, 1);
    assert!(!session.surface_motion_is_active(SURFACE));
    present(&mut session, output);
    assert!(
        session
            .bind_presented_receiver(&end.receivers[&B])
            .is_some()
    );
}

fn set_visibility(session: &mut DockspaceSession, item: ItemId, visible: bool) {
    let mut frame = session.begin_host_frame().unwrap();
    let submitted = frame.set_item_visibility_current(item, visible).unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    let report = frame.commit().unwrap();
    assert!(matches!(
        report.submitted_action_outcome(submitted),
        Some(dockspace::runtime::HostInputOutcome::ProductActionApplied(
            dockspace::model::DockspaceActionOutcome::ItemVisibilityChanged {
                item: changed,
                visible: actual,
                changed: true,
            },
        )) if *changed == item && *actual == visible
    ));
}

fn active_visibility_reflow() -> (DockspaceSession, Sample) {
    let (mut session, _) = fixture();
    let moving = start_visibility_reflow(&mut session);
    (session, moving)
}

fn start_visibility_reflow(session: &mut DockspaceSession) -> Sample {
    set_visibility(session, C, false);
    let (_, output) = paint(session, motion(1000));
    present(session, output);
    let (moving, output) = paint(session, motion(1080));
    present(session, output);
    assert!(session.surface_motion_is_active(SURFACE));
    assert!(!moving.partition);
    moving
}

#[test]
fn backward_frame_settles_layout_motion_before_presentation() {
    for replace_clock in [false, true] {
        let (mut session, _) = active_visibility_reflow();
        let mut frame = session.begin_host_frame().unwrap();
        frame.set_motion(motion(1040)).unwrap();
        if replace_clock {
            // Time moves forward again before paint, but is still behind the 1080 ms sample.
            frame.set_motion(motion(1050)).unwrap();
        }
        frame.measure_surface(SURFACE, metrics()).unwrap();
        let (settled, output) = paint_measured(frame);
        assert!(!session.surface_motion_is_active(SURFACE));
        assert!(settled.partition);
        assert_eq!(settled.splitters, 1);
        let splitter = &settled.splitter_receivers[0].0;
        assert!(session.bind_presented_receiver(splitter).is_none());
        present(&mut session, output);
        assert!(session.bind_presented_receiver(splitter).is_some());
    }
}

#[test]
fn completed_reflow_survives_clock_rewind_and_settings_change() {
    let (mut session, _) = active_visibility_reflow();
    let (finished, output) = paint(&mut session, motion(2000));
    present(&mut session, output);
    assert!(!session.surface_motion_is_active(SURFACE));
    assert!(finished.partition);

    let mut rewound = motion(1040);
    rewound.settings.drop_preview = Transition::Instant;
    let (sample, output) = paint(&mut session, rewound);
    assert_eq!(sample.panes, finished.panes);
    assert!(sample.partition);
    assert_eq!(sample.splitters, finished.splitters);
    assert!(!session.surface_motion_is_active(SURFACE));
    present(&mut session, output);
}

#[test]
fn session_recovers_from_saturated_layout_clock() {
    let (mut session, moving) = active_visibility_reflow();
    let saturated = MotionFrame {
        now: Duration::MAX,
        ..motion(1080)
    };
    let (finished, output) = paint(&mut session, saturated);
    present(&mut session, output);
    assert_ne!(finished.panes, moving.panes);
    assert!(finished.partition);
    assert!(!session.surface_motion_is_active(SURFACE));

    let (recovered, output) = paint(&mut session, motion(1120));
    present(&mut session, output);
    assert_eq!(recovered.panes, finished.panes);
    assert!(recovered.partition);
    assert!(!session.surface_motion_is_active(SURFACE));

    set_visibility(&mut session, C, true);
    let (restarted, output) = paint(&mut session, motion(1160));
    present(&mut session, output);
    assert!(restarted.panes.contains_key(&C));
    assert!(!restarted.partition);
    assert!(session.surface_motion_is_active(SURFACE));
}

fn defer_motion(session: &mut DockspaceSession, motion: MotionFrame) {
    let mut frame = session.begin_host_frame().unwrap();
    frame.set_motion(motion).unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    assert!(frame.commit().unwrap().surface_commits().is_empty());
}

#[test]
fn stale_reflow_survives_deferred_paint_until_layout_motion_is_disabled() {
    let mut off = motion(1120);
    off.settings.mode = MotionMode::Off;
    for disable_before_visibility_change in [false, true] {
        let (mut session, _) = active_visibility_reflow();
        if disable_before_visibility_change {
            let mut frame = session.begin_host_frame().unwrap();
            frame.set_motion(off).unwrap();
            frame.set_item_visibility_current(C, true).unwrap();
            assert!(frame.commit().unwrap().workspace_changed());
        } else {
            set_visibility(&mut session, C, true);
            defer_motion(&mut session, motion(1100));
            assert!(session.surface_motion_is_active(SURFACE));
            defer_motion(&mut session, off);
        }
        assert!(!session.surface_motion_is_active(SURFACE));

        let (after, output) = paint(&mut session, off);
        assert!(after.partition);
        assert_eq!(after.splitters, 2);
        present(&mut session, output);
    }
}

#[test]
fn invalid_deferred_clock_discards_stale_layout_motion() {
    for now in [Duration::from_millis(1040), Duration::MAX] {
        let (mut session, _) = active_visibility_reflow();
        set_visibility(&mut session, C, true);
        assert!(session.surface_motion_is_active(SURFACE));

        defer_motion(
            &mut session,
            MotionFrame {
                now,
                ..motion(1080)
            },
        );
        assert!(!session.surface_motion_is_active(SURFACE), "{now:?}");
    }
}

#[test]
fn resetting_the_layout_discards_motion_even_when_the_surface_id_is_reused() {
    let (mut session, moving) = active_visibility_reflow();
    let before = session.version();
    let reset = session.prepare_layout_reset(split_layout()).unwrap();
    let report = session
        .begin_layout_reset_frame(&reset)
        .unwrap()
        .commit()
        .unwrap();
    assert!(report.workspace_changed());
    assert!(!session.version().is_same_epoch(before));
    assert!(session.view().surface(SURFACE).is_some());
    assert!(
        session
            .bind_presented_receiver(&moving.receivers[&A])
            .is_none()
    );
    assert!(!session.surface_motion_is_active(SURFACE));
}

#[test]
fn removing_a_surface_discards_motion_without_changing_the_workspace_epoch() {
    let (mut session, _) = active_visibility_reflow();
    let before = session.version();
    let mut frame = session.begin_host_frame().unwrap();
    frame.request_close_root_current(ROOT).unwrap();
    let requested = frame.commit().unwrap();
    let [HostInputOutcome::CloseRequested { plan, .. }] = requested.inputs() else {
        panic!("the root close must publish its approval roster");
    };

    let mut frame = session.begin_host_frame().unwrap();
    for item in plan.items() {
        frame
            .resolve_close(plan.request(), item.token(), CloseDecision::Allow)
            .unwrap();
    }
    assert!(frame.commit().unwrap().workspace_changed());
    assert!(session.version().is_same_epoch(before));
    assert!(session.view().surface(SURFACE).is_none());
    assert!(!session.surface_motion_is_active(SURFACE));
}

fn assert_unavailable_motion_stopped(session: &DockspaceSession, report: &HostFrameReport) {
    let [commit] = report.surface_commits() else {
        panic!(
            "expected one unavailable contribution, got {:?}",
            report.surface_commits()
        );
    };
    assert_eq!(commit.surface(), SURFACE);
    assert_eq!(commit.status(), HostSurfaceCommitStatus::Unavailable);
    assert!(!session.surface_motion_is_active(SURFACE));
}

#[test]
fn empty_bounds_discard_layout_motion_after_deferred_paint() {
    let (mut session, moving) = active_visibility_reflow();
    settle(&mut session);
    assert!(session.surface_motion_is_active(SURFACE));
    let receiver = &moving.receivers[&A];
    assert!(session.bind_presented_receiver(receiver).is_some());

    let mut frame = session.begin_host_frame().unwrap();
    let empty = UniformSurfaceMetrics::new(
        LogicalRect::new(0.0, 0.0, 0.0, 600.0).unwrap(),
        LogicalSize::new(40.0, 30.0).unwrap(),
        80.0,
    )
    .unwrap();
    frame.measure_surface(SURFACE, empty).unwrap();
    let report = frame.commit().unwrap();
    assert_unavailable_motion_stopped(&session, &report);
    assert!(session.bind_presented_receiver(receiver).is_none());

    let (restored, output) = paint(&mut session, motion(1120));
    assert!(restored.partition);
    assert!(!session.surface_motion_is_active(SURFACE));
    present(&mut session, output);
}

#[test]
fn unavailable_measurements_discard_layout_motion() {
    let (mut session, moving) = active_visibility_reflow();
    let mut frame = session.begin_host_frame().unwrap();
    frame
        .defer_surface(SURFACE, SurfaceUnavailableReason::TextMetricsUnavailable)
        .unwrap();
    let report = frame.commit().unwrap();
    assert_unavailable_motion_stopped(&session, &report);
    assert!(
        session
            .bind_presented_receiver(&moving.receivers[&A])
            .is_none()
    );

    let (restored, output) = paint(&mut session, motion(1120));
    assert_eq!(restored.panes, moving.panes);
    present(&mut session, output);
}

fn native_motion_frame(session: &mut DockspaceSession) -> DockspaceHostFrame<'_> {
    session
        .begin_native_host_frame(|_| NativeReceiverAnswer::Unknown)
        .unwrap()
}

fn native_motion_facts() -> NativeWindowFacts {
    NativeWindowFacts::live()
        .with_content_size(PhysicalSize::new(960.0, 600.0).unwrap())
        .with_native_scale_factor(ScaleFactor::new(1.0).unwrap())
        .with_presentation_scale_factor(ScaleFactor::new(1.0).unwrap())
        .with_input(NativeWindowInputState::ReceivesInput, None)
        .with_presentation(NativeWindowPresentationState::Visible)
}

fn refresh_native_motion_facts(session: &mut DockspaceSession, binding: NativeSurfaceBinding) {
    session
        .report_managed_native_snapshot(
            [(binding, native_motion_facts())],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
    native_motion_frame(session).commit().unwrap();
}

fn native_motion_fixture() -> (DockspaceSession, NativeSurfaceBinding, Sample) {
    let mut policy = DockPolicy::default();
    policy.set_allow_native_surfaces(true);
    let mut session = DockspaceSession::from_layout(split_layout(), policy).unwrap();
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
        .register_native_root(SURFACE, HostWindowToken::new(1))
        .unwrap();
    let registered = native_motion_frame(&mut session).commit().unwrap();
    let [binding] = registered.native_bindings() else {
        panic!("the external root must have one native binding");
    };
    refresh_native_motion_facts(&mut session, *binding);
    let (initial, output) = paint(&mut session, motion(0));
    present(&mut session, output);
    (session, *binding, initial)
}

fn native_visibility_reflow() -> (DockspaceSession, NativeSurfaceBinding) {
    let (mut session, binding, _) = native_motion_fixture();
    start_visibility_reflow(&mut session);
    (session, binding)
}

#[test]
fn native_observation_refresh_preserves_layout_motion_at_start_and_during_retarget() {
    let (mut session, binding, initial) = native_motion_fixture();
    refresh_native_motion_facts(&mut session, binding);
    set_visibility(&mut session, C, false);
    let (start, output) = paint(&mut session, motion(1000));
    assert_eq!(start.panes[&A], initial.panes[&A]);
    assert!(session.surface_motion_is_active(SURFACE));
    present(&mut session, output);

    let (middle, old_output) = paint(&mut session, motion(1080));
    assert_ne!(middle.panes[&A], initial.panes[&A]);
    // Leave this intermediate frame unconfirmed. The in-flight trajectory owns
    // the current sampled pose, while the previous frame was actually shown.
    refresh_native_motion_facts(&mut session, binding);
    set_visibility(&mut session, C, true);
    let (redirected, new_output) = paint(&mut session, motion(1080));
    assert_eq!(redirected.panes[&A], middle.panes[&A]);
    assert!(session.surface_motion_is_active(SURFACE));
    session
        .report_surface_presentation(old_output, SurfacePresentationResult::Dropped)
        .unwrap();
    present(&mut session, new_output);

    let (settled, output) = paint(&mut session, motion(2000));
    assert_eq!(settled.panes, initial.panes);
    assert!(settled.partition);
    assert!(!session.surface_motion_is_active(SURFACE));
    present(&mut session, output);
}

fn minimize_window(session: &mut DockspaceSession, binding: NativeSurfaceBinding) {
    session
        .report_managed_native_snapshot(
            [(
                binding,
                NativeWindowFacts::live()
                    .with_presentation(NativeWindowPresentationState::Minimized),
            )],
            NativeWorkAreaRoster::Unknown,
        )
        .unwrap();
}

#[test]
fn native_coordinate_invalidation_discards_layout_motion_without_measurement() {
    let (mut session, binding) = native_visibility_reflow();
    assert!(session.presented_surface(SURFACE).is_some());
    minimize_window(&mut session, binding);
    let report = native_motion_frame(&mut session).commit().unwrap();
    assert!(report.surface_commits().is_empty());
    assert!(session.presented_surface(SURFACE).is_none());
    assert!(!session.surface_motion_is_active(SURFACE));
}

#[test]
fn coordinate_authority_unavailable_discards_stale_layout_motion_on_measurement() {
    let (mut session, binding) = native_visibility_reflow();
    set_visibility(&mut session, C, true);
    assert!(session.surface_motion_is_active(SURFACE));
    minimize_window(&mut session, binding);
    let report = native_motion_frame(&mut session).commit().unwrap();
    assert!(report.surface_commits().is_empty());
    assert!(!session.surface_motion_is_active(SURFACE));

    let mut frame = native_motion_frame(&mut session);
    frame.measure_surface(SURFACE, metrics()).unwrap();
    let report = frame.commit().unwrap();
    assert_unavailable_motion_stopped(&session, &report);
}

fn measure_popup(frame: &mut DockspaceHostFrame<'_>, popup_bounds: LogicalRect) {
    let dock_bounds = LogicalRect::new(0.0, 0.0, 960.0, 600.0).unwrap();
    let controls = TabStripControlMetrics::new(0.0)
        .unwrap()
        .with_tab_list_menu(
            TabStripControlMetric::new(20.0, TabStripControlPlacement::ReservedTrailing).unwrap(),
        );
    let strip = TabStripMetrics::new(0.0, 0.0)
        .unwrap()
        .with_after_tabs_width(512.0)
        .unwrap()
        .with_controls(controls)
        .with_tab_list_menu(TabListMenuMetrics::new(24.0, 8.0, 8.0, 2.0, 92.0, 10.0).unwrap());
    frame
        .measure_surface_with(SURFACE, |question| {
            Ok::<_, DockspaceRuntimeError>(match question {
                Question::DockBounds { .. } => Answer::Bounds(dock_bounds),
                Question::PopupPlaneBounds { .. } => Answer::Bounds(popup_bounds),
                Question::PaneSizing { .. } => {
                    Answer::PaneSizing(LogicalSize::new(40.0, 30.0).unwrap().into())
                }
                Question::TabIntrinsic { .. } => Answer::TabIntrinsic(80.0),
                Question::TabStrip { .. } => Answer::TabStrip(strip),
            })
        })
        .unwrap();
}

#[test]
fn unavailable_popup_geometry_discards_layout_motion() {
    let (mut session, _) = fixture();
    set_visibility(&mut session, C, false);
    for now in [1000, 1080] {
        let mut frame = session.begin_host_frame().unwrap();
        frame.set_motion(motion(now)).unwrap();
        measure_popup(
            &mut frame,
            LogicalRect::new(0.0, 0.0, 960.0, 600.0).unwrap(),
        );
        let (_, output) = paint_measured(frame);
        present(&mut session, output);
    }
    assert!(session.surface_motion_is_active(SURFACE));

    let mut frame = session.begin_host_frame().unwrap();
    let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
    let mut open = None;
    plan.visit_surface_program(|step| {
        if let Step::Operation {
            operation: Operation::TabStripControl(control),
            ..
        } = step
            && control.kind() == TabStripControlKind::TabListMenu
            && open.is_none()
        {
            open = plan.prepare_tab_strip_control_activation(control);
        }
        Ok::<_, ()>(())
    })
    .unwrap();
    frame.commit().unwrap();

    let mut frame = session.begin_host_frame().unwrap();
    frame
        .submit_surface_action(open.expect("the moving tab bar has a menu control"))
        .unwrap();
    // The popup plane excludes the menu's anchor, while dock layout bounds stay valid.
    measure_popup(
        &mut frame,
        LogicalRect::new(0.0, 100.0, 260.0, 80.0).unwrap(),
    );
    let report = frame.commit().unwrap();
    assert_unavailable_motion_stopped(&session, &report);
}

#[test]
fn visibility_retargets_from_the_sampled_pose_while_earlier_outputs_are_unsettled() {
    let (mut session, before) = fixture();
    let original_weights = session
        .view()
        .root(ROOT)
        .unwrap()
        .content()
        .unwrap()
        .split()
        .unwrap()
        .weights()
        .collect::<Vec<_>>();
    set_visibility(&mut session, C, false);
    let (start, first_output) = paint(&mut session, motion(1000));
    assert!(!start.panes.contains_key(&C));
    assert_eq!(start.panes[&A], before.panes[&A]);
    assert!(session.view().item(C).unwrap().is_hidden());
    let (middle, second_output) = paint(&mut session, motion(1080));
    assert_ne!(middle.panes[&A], before.panes[&A]);
    assert!(session.surface_motion_is_active(SURFACE));

    // A new semantic target must continue the running pose even while the host
    // still owns both earlier artifacts. Sampling never grants input authority.
    set_visibility(&mut session, C, true);
    let (redirected, third_output) = paint(&mut session, motion(1080));
    assert_eq!(redirected.panes[&A], middle.panes[&A]);
    assert!(redirected.panes.contains_key(&C));
    assert!(
        session
            .bind_presented_receiver(&redirected.receivers[&C])
            .is_none()
    );
    let latest = third_output.presentation_artifact();
    for (output, result) in [
        (first_output, SurfacePresentationResult::Presented),
        (second_output, SurfacePresentationResult::Dropped),
        (third_output, SurfacePresentationResult::Presented),
    ] {
        session.report_surface_presentation(output, result).unwrap();
    }
    let mut frame = session.begin_host_frame().unwrap();
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .unwrap();
    let report = frame.commit().unwrap();
    assert!(
        report
            .surface_presentation_commits()
            .iter()
            .any(|commit| commit.presents(latest))
    );
    assert!(!session.view().item(C).unwrap().is_hidden());
    assert!(
        session
            .bind_presented_receiver(&redirected.receivers[&C])
            .is_some()
    );
    assert!(
        session
            .bind_presented_receiver(&start.receivers[&A])
            .is_none()
    );

    let (end, output) = paint(&mut session, motion(2000));
    assert_eq!(end.panes, before.panes);
    assert!(end.partition);
    assert_eq!(end.splitters, 2);
    assert!(!session.surface_motion_is_active(SURFACE));
    present(&mut session, output);
    let restored_weights = session
        .view()
        .root(ROOT)
        .unwrap()
        .content()
        .unwrap()
        .split()
        .unwrap()
        .weights()
        .collect::<Vec<_>>();
    assert_eq!(restored_weights, original_weights);
}

#[test]
fn disabling_or_reducing_motion_settles_a_visibility_reflow_with_fresh_receivers() {
    for reduced in [false, true] {
        let (mut session, _) = fixture();
        set_visibility(&mut session, C, false);
        let (_, output) = paint(&mut session, motion(1000));
        present(&mut session, output);
        let (moving, output) = paint(&mut session, motion(1040));
        assert!(session.surface_motion_is_active(SURFACE));
        present(&mut session, output);
        let mut immediate = motion(1040);
        if reduced {
            immediate.preference = MotionPreference::Reduced;
        } else {
            immediate.settings.mode = MotionMode::Off;
        }
        let (settled, output) = paint(&mut session, immediate);
        assert!(!session.surface_motion_is_active(SURFACE));
        assert!(settled.partition);
        assert_eq!(settled.splitters, 1);
        assert_eq!(settled.panes.len(), 2);
        assert_ne!(settled.panes[&A], moving.panes[&A]);
        assert!(session.view().item(C).unwrap().is_hidden());
        present(&mut session, output);
        assert!(
            session
                .bind_presented_receiver(&settled.receivers[&A])
                .is_some()
        );
        let (later, output) = paint(&mut session, immediate);
        assert_eq!(later.panes, settled.panes);
        assert!(!session.surface_motion_is_active(SURFACE));
        present(&mut session, output);
    }
}

const PREVIEW: ItemId = ItemId::new(20);
const INSPECTOR: ItemId = ItemId::new(21);
const HISTORY: ItemId = ItemId::new(4);
const FLOATING: FloatingPresentationId = FloatingPresentationId::new(1);
const FLOATING_ROOT: RootId = RootId::new(2);
const POINTER: PointerId = PointerId::new(1);

fn nested_editor() -> DockspaceSession {
    let center = DockspaceNode::split(
        DockspaceAxis::Vertical,
        [
            (DockspaceNode::central_tabs([A, HISTORY]), 0.74),
            (DockspaceNode::tabs([B]), 0.26),
        ],
    )
    .unwrap();
    let main = DockspaceNode::split(
        DockspaceAxis::Horizontal,
        [(DockspaceNode::tabs([C]), 0.20), (center, 0.80)],
    )
    .unwrap();
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(ROOT, main),
    )
    .with_contained(DockspaceContainedLayout::new(
        FLOATING,
        DockspaceRootLayout::new(
            FLOATING_ROOT,
            DockspaceNode::central_tabs_with_selection([PREVIEW, INSPECTOR], Some(INSPECTOR))
                .unwrap(),
        ),
        LogicalRect::new(580.0, 80.0, 300.0, 320.0).unwrap(),
    ))])
    .unwrap();
    let mut session = DockspaceSession::from_layout(layout, DockPolicy::default()).unwrap();
    session.enable_host_pointer().unwrap();
    let (_, output) = paint(&mut session, motion(0));
    present(&mut session, output);
    session
}

fn pointer_edge(
    session: &mut DockspaceSession,
    event: HostPointerEvent,
    point: LogicalPoint,
    now: u64,
    trace: &str,
) -> HostFrameReport {
    let hit = session
        .host_pointer_hit(SURFACE, point)
        .unwrap_or_else(|| panic!("{trace}: the painted point has no presented surface"));
    let surface = hit.surface();
    let delivery = hit.delivery();
    let drag_delivery = hit.drag_delivery();
    let mut facts = delivery.as_ref().map_or_else(
        || HostPointerReceiverFacts::unknown().with_clear_hover_lane(&surface),
        HostPointerReceiverFacts::delivery,
    );
    if let Some(receiver) = drag_delivery.as_ref() {
        facts = facts.with_drag_delivery(receiver);
    }
    let capture = if matches!(
        event,
        HostPointerEvent::ButtonReleased(PointerButton::Primary)
    ) {
        HostPointerCapture::None
    } else {
        HostPointerCapture::ProviderEndpoint
    };
    let mut frame = session.begin_host_frame().expect(trace);
    frame.set_motion(motion(now)).expect(trace);
    frame
        .submit_host_pointer(
            HostPointerInput::new(
                POINTER,
                event,
                HostPointerRoute::new(surface, point),
                HostPointerRoute::new(surface, point),
                capture,
                facts,
            )
            .with_metadata(PointerEventMetadata::new(
                PointerDeviceKind::Mouse,
                Duration::from_millis(now),
            )),
        )
        .expect(trace);
    frame
        .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
        .expect(trace);
    frame.commit().expect(trace)
}

fn assert_drained_editor(session: &DockspaceSession, trace: &str) {
    let view = session.view();
    assert!(view.contained(FLOATING).is_none(), "{trace}");
    assert!(view.root(FLOATING_ROOT).is_none(), "{trace}");
    assert_eq!(
        view.surface(SURFACE).unwrap().contained_count(),
        0,
        "{trace}"
    );
    for item in [A, B, C, HISTORY, PREVIEW, INSPECTOR] {
        let location = view.item(item).expect(trace);
        assert_eq!(location.root(), ROOT, "{trace}: {item:?}");
        assert_eq!(location.surface(), SURFACE, "{trace}: {item:?}");
    }
}

#[test]
fn drained_contained_central_tabs_keep_nested_resize_usable_across_motion_presentations() {
    for edge in [None, Some(DockEdge::Left)] {
        for interrupt in [false, true] {
            if edge.is_none() && interrupt {
                continue;
            }
            let trace = format!("edge={edge:?}, interrupt={interrupt}");
            let mut session = nested_editor();
            for (step, (item, target)) in [(PREVIEW, A), (INSPECTOR, B)].into_iter().enumerate() {
                let now = u64::try_from(step).unwrap() * 16;
                let placement =
                    edge.map_or(DockPlacement::Center(DockAnchor::Item(target)), |edge| {
                        DockPlacement::InnerEdge {
                            anchor: DockAnchor::Item(target),
                            edge,
                            fraction: DockFraction::new(0.35).unwrap(),
                        }
                    });
                let mut frame = session.begin_host_frame().expect(&trace);
                frame.set_motion(motion(now)).expect(&trace);
                frame.dock_item_current(item, placement).expect(&trace);
                frame
                    .complete_unpainted_surfaces(SurfaceUnavailableReason::Deferred)
                    .expect(&trace);
                assert!(frame.commit().expect(&trace).workspace_changed(), "{trace}");
                let (_, output) = paint(&mut session, motion(now));
                present(&mut session, output);
            }
            assert_drained_editor(&session, &trace);
            let (moving, output) = paint(&mut session, motion(32));
            let animating = session.surface_motion_is_active(SURFACE);
            assert_eq!(animating, edge.is_some(), "{trace}");
            present(&mut session, output);

            if interrupt {
                // Animated layouts intentionally expose no structural splitter.
                // A real attempt at the visible pane boundary must still end cleanly.
                assert!(moving.splitter_receivers.is_empty(), "{trace}");
                let outline = moving.panes[&C];
                let start = LogicalPoint::new(
                    outline.max().x() + 1.0,
                    outline.y() + outline.height() * 0.5,
                )
                .unwrap();
                let end = LogicalPoint::new(start.x() + 20.0, start.y()).unwrap();
                let version = session.version();
                for (now, event, point) in [
                    (
                        33,
                        HostPointerEvent::ButtonPressed(PointerButton::Primary),
                        start,
                    ),
                    (34, HostPointerEvent::Moved, end),
                    (
                        35,
                        HostPointerEvent::ButtonReleased(PointerButton::Primary),
                        end,
                    ),
                ] {
                    let report = pointer_edge(&mut session, event, point, now, &trace);
                    assert!(!report.workspace_changed(), "{trace}: {report:?}");
                    let (_, output) = paint(&mut session, motion(now));
                    present(&mut session, output);
                }
                assert_eq!(session.version(), version, "{trace}");
                assert!(!session.has_active_gesture(), "{trace}");
            }

            let settled_at = if animating { 1000 } else { 40 };
            let (settled, output) = paint(&mut session, motion(settled_at));
            present(&mut session, output);
            assert!(!session.surface_motion_is_active(SURFACE), "{trace}");
            assert!(settled.splitters >= 2, "{trace}");
            for index in 0..settled.splitters {
                let now = settled_at + 100 + u64::try_from(index).unwrap() * 64;
                let (before, output) = paint(&mut session, motion(now));
                present(&mut session, output);
                let (descriptor, bounds) = before.splitter_receivers[index];
                let start = descriptor.center();
                let horizontal = bounds.height() > bounds.width();
                let end = LogicalPoint::new(
                    start.x() + if horizontal { 24.0 } else { 0.0 },
                    start.y() + if horizontal { 0.0 } else { 24.0 },
                )
                .unwrap();
                for (offset, event, point) in [
                    (
                        1,
                        HostPointerEvent::ButtonPressed(PointerButton::Primary),
                        start,
                    ),
                    (17, HostPointerEvent::Moved, end),
                    (
                        33,
                        HostPointerEvent::ButtonReleased(PointerButton::Primary),
                        end,
                    ),
                ] {
                    let report = pointer_edge(&mut session, event, point, now + offset, &trace);
                    assert!(
                        !report
                            .manipulation_feedback()
                            .iter()
                            .any(|feedback| matches!(
                                feedback.status(),
                                DockspaceManipulationStatus::Cancelled(_)
                                    | DockspaceManipulationStatus::Rejected(_)
                            )),
                        "{trace}, splitter={index}: {report:?}"
                    );
                    let (_, output) = paint(&mut session, motion(now + offset));
                    assert!(!session.surface_motion_is_active(SURFACE), "{trace}");
                    present(&mut session, output);
                }
                let (after, output) = paint(&mut session, motion(now + 40));
                present(&mut session, output);
                assert_ne!(before.panes, after.panes, "{trace}, splitter={index}");
                assert!(!session.has_active_gesture(), "{trace}, splitter={index}");
                assert!(!session.has_pending_presentation(), "{trace}");
                assert_drained_editor(&session, &trace);
            }
        }
    }
}
