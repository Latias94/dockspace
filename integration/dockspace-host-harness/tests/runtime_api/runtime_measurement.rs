use std::collections::BTreeSet;
use std::convert::Infallible;

use dockspace::geometry::{LogicalRect, LogicalSize};
use dockspace::model::{
    DockspaceLayout, DockspaceNode, DockspaceRootLayout, DockspaceSurfaceLayout, ItemId, RootId,
    SurfaceId, TabLabel,
};
use dockspace::policy::{DockPolicy, TabBarVisibility};
use dockspace::runtime::{
    DockspaceRuntimeError, DockspaceSession,
    paint::{
        DockPresentationConfig, DockspaceVisualKind, SurfaceMeasurementAnswer,
        SurfaceMeasurementRequest, SurfacePaintProgramOperation, SurfacePaintProgramStep,
        SurfaceUnavailableReason, SurfaceWork, SurfaceWorkDeferred, TabStripMetrics,
        UniformSurfaceMetrics,
    },
    pointer::DockspaceInteractionError,
};

const SURFACE: SurfaceId = SurfaceId::new(1);
const ROOT: RootId = RootId::new(1);
const FIRST: ItemId = ItemId::new(1);
const SECOND: ItemId = ItemId::new(2);

fn session() -> DockspaceSession {
    DockspaceSession::from_layout(layout(), DockPolicy::default())
        .expect("measurement test session initializes")
}

fn layout() -> DockspaceLayout {
    DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(ROOT, DockspaceNode::central_tabs([FIRST, SECOND])),
    )])
    .expect("measurement test layout validates")
}

fn bounds() -> LogicalRect {
    LogicalRect::new(0.0, 0.0, 800.0, 600.0).expect("test bounds validate")
}

fn minimum() -> LogicalSize {
    LogicalSize::new(64.0, 48.0).expect("test minimum validates")
}

fn answer(request: SurfaceMeasurementRequest, bounds: LogicalRect) -> SurfaceMeasurementAnswer {
    match request {
        SurfaceMeasurementRequest::DockBounds { .. }
        | SurfaceMeasurementRequest::PopupPlaneBounds { .. } => {
            SurfaceMeasurementAnswer::Bounds(bounds)
        }
        SurfaceMeasurementRequest::PaneSizing { .. } => {
            SurfaceMeasurementAnswer::PaneSizing((minimum()).into())
        }
        SurfaceMeasurementRequest::TabIntrinsic { .. } => {
            SurfaceMeasurementAnswer::TabIntrinsic(96.0)
        }
        SurfaceMeasurementRequest::TabStrip { .. } => SurfaceMeasurementAnswer::TabStrip(
            TabStripMetrics::new(0.0, 0.0).expect("test strip metrics validate"),
        ),
    }
}

#[test]
fn product_measurement_seam_hides_manifest_keys_and_builds_a_ready_plan() {
    let mut session = session();
    let mut pane_items = BTreeSet::new();
    let mut tab_items = BTreeSet::new();
    let mut layout_labels = Vec::new();
    let mut tab_strips = 0;
    let mut dock_bounds = 0;

    let mut frame = session
        .begin_host_frame()
        .expect("measurement frame begins");
    frame
        .measure_surface_with(SURFACE, |request| {
            Ok::<_, DockspaceRuntimeError>(match request {
                SurfaceMeasurementRequest::DockBounds { surface } => {
                    assert_eq!(surface, SURFACE);
                    dock_bounds += 1;
                    SurfaceMeasurementAnswer::Bounds(bounds())
                }
                SurfaceMeasurementRequest::PopupPlaneBounds { surface } => {
                    assert_eq!(surface, SURFACE);
                    SurfaceMeasurementAnswer::Bounds(bounds())
                }
                SurfaceMeasurementRequest::PaneSizing { visual, item } => {
                    assert_eq!(visual.kind(), DockspaceVisualKind::Pane);
                    pane_items.insert(item);
                    SurfaceMeasurementAnswer::PaneSizing((minimum()).into())
                }
                SurfaceMeasurementRequest::TabIntrinsic {
                    visual,
                    bar,
                    key,
                    label,
                } => {
                    assert_eq!(visual.kind(), DockspaceVisualKind::Tab);
                    assert_eq!(bar.kind(), DockspaceVisualKind::TabBar);
                    match label {
                        TabLabel::Item(item) => {
                            assert_eq!(key.item(), Some(item));
                            tab_items.insert(item);
                        }
                        TabLabel::Layout { title } => {
                            assert!(key.item().is_none());
                            layout_labels.push(title.to_owned());
                        }
                    }
                    SurfaceMeasurementAnswer::TabIntrinsic(96.0)
                }
                SurfaceMeasurementRequest::TabStrip { visual, visibility } => {
                    assert_eq!(visual.kind(), DockspaceVisualKind::TabBar);
                    assert_eq!(visibility, TabBarVisibility::Visible);
                    tab_strips += 1;
                    SurfaceMeasurementAnswer::TabStrip(
                        TabStripMetrics::new(0.0, 0.0).expect("test strip metrics validate"),
                    )
                }
            })
        })
        .expect("product measurement answers satisfy the frozen manifest");
    frame.commit().expect("measurement frame commits");

    assert_eq!(dock_bounds, 1);
    assert_eq!(pane_items, BTreeSet::from([Some(FIRST), Some(SECOND)]));
    assert_eq!(tab_items, BTreeSet::from([FIRST, SECOND]));
    assert_eq!(layout_labels, ["Tabs"]);
    assert_eq!(tab_strips, 1);

    let mut paint = session.begin_host_frame().expect("paint frame begins");
    let plan = paint
        .paint_plan(SURFACE)
        .expect("ready plan lookup succeeds")
        .expect("ready plan is paintable");
    let mut first_tab_bar = None;
    let mut pane_bar_ids = Vec::new();
    let mut tab_bar_ids = Vec::new();
    plan.visit_surface_program(|step| {
        if let SurfacePaintProgramStep::Operation { operation, .. } = step {
            match operation {
                SurfacePaintProgramOperation::TabBar(bar) if first_tab_bar.is_none() => {
                    first_tab_bar = Some(bar.visual_id());
                }
                SurfacePaintProgramOperation::Pane(pane) => {
                    pane_bar_ids.push(pane.tab_bar_visual_id());
                }
                SurfacePaintProgramOperation::Tab(tab) => {
                    tab_bar_ids.push(tab.tab_bar_visual_id());
                }
                _ => {}
            }
        }
        Ok::<_, Infallible>(())
    })
    .expect("the ready plan exposes its paint program");
    let bar = first_tab_bar.expect("the central tabs leaf has one tab bar");
    assert!(
        pane_bar_ids
            .into_iter()
            .all(|pane_bar| pane_bar == Some(bar))
    );
    assert!(tab_bar_ids.into_iter().all(|tab_bar| tab_bar == bar));
}

#[test]
fn prepare_surface_with_measures_once_and_reuses_the_answered_surface() {
    let mut session = session();
    let mut frame = session
        .begin_host_frame()
        .expect("preparation frame begins");
    let mut requests = 0;
    {
        let work = frame
            .prepare_surface_with(SURFACE, |request| {
                requests += 1;
                Ok::<_, DockspaceRuntimeError>(answer(request, bounds()))
            })
            .expect("the first preparation measures the unmeasured surface");
        assert!(matches!(work, SurfaceWork::Ready(_)));
    }
    assert!(requests > 0, "the unmeasured surface needs renderer facts");
    {
        let work = frame
            .prepare_surface_with::<DockspaceRuntimeError>(SURFACE, |_| {
                panic!("an answered surface must not be measured twice")
            })
            .expect("the answered surface remains paintable");
        assert!(matches!(work, SurfaceWork::Ready(_)));
    }
    frame.commit().expect("the preparation frame commits");
}

#[test]
fn prepare_surface_with_refreshes_a_ready_surface_and_remeasures_only_after_restart() {
    let mut session = session();
    let mut initial = session.begin_host_frame().unwrap();
    initial
        .measure_surface(
            SURFACE,
            UniformSurfaceMetrics::new(bounds(), minimum(), 96.0).unwrap(),
        )
        .unwrap();
    initial.commit().unwrap();

    let mut frame = session.begin_host_frame().unwrap();
    frame.select_item_current(SECOND).unwrap();
    for width in [1000.0, 600.0] {
        if width == 600.0 {
            frame.restart_encoding_pass().unwrap();
        }
        let target = LogicalRect::new(0.0, 0.0, width, 600.0).unwrap();
        let plan = frame
            .prepare_surface_with(SURFACE, |request| {
                Ok::<_, DockspaceRuntimeError>(answer(request, target))
            })
            .unwrap()
            .ready()
            .expect("each new pass refreshes the eligible ready surface");
        assert_eq!(plan.bounds(), target);
    }
    frame.commit().unwrap();
    assert!(session.view().item(SECOND).unwrap().is_active());
    let mut inspect = session.begin_host_frame().unwrap();
    assert_eq!(
        inspect
            .paint_plan(SURFACE)
            .unwrap()
            .unwrap()
            .bounds()
            .width(),
        600.0
    );
}

#[test]
fn prepare_surface_with_retains_an_unavailable_answer_until_a_new_encoding_pass() {
    let mut session = session();
    let mut frame = session.begin_host_frame().unwrap();
    let work = frame
        .prepare_surface_with(SURFACE, |_| {
            Ok::<_, DockspaceRuntimeError>(SurfaceMeasurementAnswer::Unavailable(
                SurfaceUnavailableReason::ContentUnavailable,
            ))
        })
        .unwrap();
    assert!(matches!(
        work,
        SurfaceWork::Deferred(SurfaceWorkDeferred::Unmeasured)
    ));
    let repeated = frame
        .prepare_surface_with::<DockspaceRuntimeError>(SURFACE, |_| {
            panic!("an unavailable answer also completes the surface's measurement pass")
        })
        .unwrap();
    assert!(matches!(
        repeated,
        SurfaceWork::Deferred(SurfaceWorkDeferred::Unmeasured)
    ));

    frame.restart_encoding_pass().unwrap();
    assert!(
        frame
            .prepare_surface_with(SURFACE, |request| {
                Ok::<_, DockspaceRuntimeError>(answer(request, bounds()))
            })
            .unwrap()
            .ready()
            .is_some()
    );
    frame.commit().unwrap();
}

#[test]
fn prepare_surface_with_preserves_the_adapter_error_and_rolls_back_partial_measurements() {
    let mut session = session();
    let before = session.version();
    let mut frame = session.begin_host_frame().unwrap();
    frame.select_item_current(SECOND).unwrap();
    let mut failed = false;
    let error = frame
        .prepare_surface_with(SURFACE, |request| {
            assert!(
                !failed,
                "the first adapter error stops measurement callbacks"
            );
            if matches!(request, SurfaceMeasurementRequest::TabIntrinsic { .. }) {
                failed = true;
                Err::<_, Box<dyn std::error::Error>>(
                    std::io::Error::other("font unavailable").into(),
                )
            } else {
                Ok(answer(request, bounds()))
            }
        })
        .err()
        .expect("an adapter error is returned without a partial paint plan");
    assert_eq!(
        error.downcast_ref::<std::io::Error>().unwrap().kind(),
        std::io::ErrorKind::Other
    );
    assert!(failed);
    drop(frame);
    assert_eq!(session.version(), before);
    assert!(session.view().item(FIRST).unwrap().is_active());

    let mut retry = session.begin_host_frame().unwrap();
    assert!(
        retry
            .prepare_surface_with(SURFACE, |request| {
                Ok::<_, DockspaceRuntimeError>(answer(request, bounds()))
            })
            .unwrap()
            .ready()
            .is_some()
    );
    retry.commit().unwrap();
}

#[test]
fn independent_measurement_error_preserves_ready_geometry_and_can_retry_without_encoding() {
    let mut session = session();
    let mut initial = session.begin_host_frame().unwrap();
    initial
        .measure_surface(
            SURFACE,
            UniformSurfaceMetrics::new(bounds(), minimum(), 96.0).unwrap(),
        )
        .unwrap();
    initial.commit().unwrap();

    let mut frame = session.begin_host_frame().unwrap();
    let updated = LogicalRect::new(0.0, 0.0, 1000.0, 700.0).unwrap();
    let mut stopped = false;
    let error = frame
        .measure_surface_with(SURFACE, |request| {
            assert!(!stopped, "a measurement error ends this resolver traversal");
            if matches!(request, SurfaceMeasurementRequest::PaneSizing { .. }) {
                stopped = true;
                Err::<_, Box<dyn std::error::Error>>(
                    std::io::Error::other("pane metadata is invalid").into(),
                )
            } else {
                Ok(answer(request, updated))
            }
        })
        .unwrap_err();
    assert_eq!(error.to_string(), "pane metadata is invalid");
    assert!(stopped);
    assert_eq!(
        frame.paint_plan(SURFACE).unwrap().unwrap().bounds(),
        bounds()
    );

    frame
        .measure_surface_with(SURFACE, |request| {
            Ok::<_, DockspaceRuntimeError>(answer(request, updated))
        })
        .unwrap();
    let report = frame.commit().unwrap();
    assert!(!report.workspace_changed());
    assert!(session.view().item(FIRST).unwrap().is_active());
    let mut inspect = session.begin_host_frame().unwrap();
    assert_eq!(
        inspect.paint_plan(SURFACE).unwrap().unwrap().bounds(),
        updated
    );
}

#[test]
fn explicit_presentation_config_controls_compiled_geometry() {
    let config = DockPresentationConfig::builder()
        .tab_bar_height(44.0)
        .build()
        .expect("custom presentation geometry validates");
    let mut session = DockspaceSession::from_layout_with_presentation_config(
        layout(),
        DockPolicy::default(),
        config,
    )
    .expect("custom presentation session initializes");

    let mut frame = session
        .begin_host_frame()
        .expect("custom measurement frame begins");
    frame
        .measure_surface(
            SURFACE,
            UniformSurfaceMetrics::new(bounds(), minimum(), 96.0)
                .expect("custom uniform metrics validate"),
        )
        .expect("custom surface measurement succeeds");
    frame.commit().expect("custom measurement frame commits");

    let mut paint = session
        .begin_host_frame()
        .expect("custom paint frame begins");
    let plan = paint
        .paint_plan(SURFACE)
        .expect("custom paint plan lookup succeeds")
        .expect("custom ready plan is paintable");
    let mut first_tab_bar_height = None;
    plan.visit_surface_program(|step| {
        if let SurfacePaintProgramStep::Operation {
            operation: SurfacePaintProgramOperation::TabBar(bar),
            ..
        } = step
        {
            first_tab_bar_height.get_or_insert(bar.bounds().height());
        }
        Ok::<_, Infallible>(())
    })
    .expect("the custom plan exposes its paint program");
    assert_eq!(
        first_tab_bar_height.expect("custom plan has one tab bar"),
        44.0
    );
}

#[test]
fn mismatched_measurement_answer_rolls_back_without_poisoning_the_session() {
    let mut session = session();
    let error = session
        .begin_host_frame()
        .expect("invalid measurement frame begins")
        .measure_surface_with(SURFACE, |_| {
            Ok::<_, DockspaceRuntimeError>(SurfaceMeasurementAnswer::PaneSizing((minimum()).into()))
        })
        .expect_err("a pane-size answer cannot satisfy a bounds request");
    assert_eq!(
        error.interaction_error(),
        Some(&DockspaceInteractionError::MeasurementAnswerMismatch)
    );

    let metrics = UniformSurfaceMetrics::new(bounds(), minimum(), 96.0)
        .expect("uniform recovery metrics validate");
    let mut retry = session.begin_host_frame().expect("retry frame begins");
    retry
        .measure_surface(SURFACE, metrics)
        .expect("the unchanged session accepts a fresh exact contribution");
    retry.commit().expect("retry frame commits");
}
