use std::time::Duration;

use egui::{Color32, FullOutput, Shape, Stroke, TouchPhase, ViewportId, epaint::ColorMode};

use super::*;

const ACCENT: Color32 = Color32::from_rgb(42, 169, 133);

fn charge_length(output: &FullOutput) -> Option<f32> {
    output
        .shapes
        .iter()
        .find_map(|clipped| match &clipped.shape {
            Shape::Path(path) if path.stroke.color == ColorMode::Solid(ACCENT) => Some(
                path.points
                    .windows(2)
                    .map(|pair| pair[0].distance(pair[1]))
                    .sum(),
            ),
            _ => None,
        })
}

fn shows_lift(output: &FullOutput) -> bool {
    output
        .shapes
        .iter()
        .any(|clipped| matches!(&clipped.shape, Shape::Rect(rect) if rect.stroke.color == ACCENT))
}

#[test]
fn touch_feedback_charges_until_the_configured_deadline_and_settles_after_cancel() {
    let (context, mut dockspace, mut panes, point) = setup_with(
        crate::DockStyle {
            touch_long_press_delay: Duration::from_millis(500),
            ..Default::default()
        },
        dockspace::policy::DockPolicy::default(),
    );
    context.global_style_mut(|style| style.visuals.selection.stroke = Stroke::new(1.0, ACCENT));

    let (output, _) = frame(
        &context,
        &mut dockspace,
        &mut panes,
        1.0,
        vec![contact(TouchPhase::Start, point)],
    );
    assert!(charge_length(&output).is_none());
    assert!(!shows_lift(&output));
    let (output, _) = frame(&context, &mut dockspace, &mut panes, 1.05, Vec::new());
    assert!(charge_length(&output).is_none());
    assert!(output.viewport_output[&ViewportId::ROOT].repaint_delay <= Duration::from_millis(50));

    let (output, events) = frame(&context, &mut dockspace, &mut panes, 1.2, Vec::new());
    let first_length = charge_length(&output).expect("a stationary hold shows a charge arc");
    assert!(first_length > 0.0);
    assert!(!shows_lift(&output));
    assert!(events.is_empty());
    assert!(output.viewport_output[&ViewportId::ROOT].repaint_delay <= Duration::from_millis(17));

    context.options_mut(|options| options.max_passes = 2.try_into().unwrap());
    let mut raw = input(Vec::new());
    raw.time = Some(1.35);
    let (output, response) = dockspace
        .run_single_surface_with_ui(&context, raw, SURFACE, &mut panes, |ui| {
            if ui.ctx().current_pass_index() == 0 {
                ui.ctx()
                    .request_discard("repeat the charging touch paint pass");
            }
        })
        .unwrap();
    let (output, receipt) = output.into_parts();
    receipt.report(crate::SurfacePresentationResult::Presented);
    assert_eq!(output.platform_output.num_completed_passes, 2);
    assert!(response.touch_events().is_empty());
    assert!(charge_length(&output).unwrap() > first_length);
    assert!(!shows_lift(&output));
    assert!(output.viewport_output[&ViewportId::ROOT].repaint_delay <= Duration::from_millis(17));

    let (output, events) = frame(&context, &mut dockspace, &mut panes, 1.5, Vec::new());
    assert!(matches!(
        events.as_slice(),
        [DockspaceTouchEvent::Armed { .. }]
    ));
    assert!(charge_length(&output).is_none());
    assert!(shows_lift(&output));
    let (output, events) = frame(&context, &mut dockspace, &mut panes, 1.55, Vec::new());
    assert!(events.is_empty());
    assert!(shows_lift(&output));

    let before = dockspace.version();
    let (output, events) = frame(
        &context,
        &mut dockspace,
        &mut panes,
        1.6,
        vec![contact(TouchPhase::Cancel, point)],
    );
    assert!(events.is_empty());
    assert!(!shows_lift(&output));
    assert!(charge_length(&output).is_none());
    assert!(!dockspace.has_active_gesture());
    assert!(!egui::Popup::is_any_open(&context));
    assert_eq!(dockspace.version(), before);
    let idle = [1.7, 1.8, 1.9, 2.0].into_iter().any(|time| {
        let (output, _) = frame(&context, &mut dockspace, &mut panes, time, Vec::new());
        output.viewport_output[&ViewportId::ROOT].repaint_delay == Duration::MAX
    });
    assert!(idle, "the cancelled touch lets the viewport become idle");
}
