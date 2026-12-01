//! Stationary overflow scrolling through actual official-egui input and output.

use super::*;
use crate::DockStyle;
use dockspace::runtime::paint::{
    SurfacePaintProgramOperation as Operation, SurfacePaintProgramStep as Step,
};

const TARGET: ItemId = ItemId::new(10);

struct OverflowPanes;

impl PaneView for OverflowPanes {
    fn title(&self, item: ItemId) -> Option<egui::WidgetText> {
        Some(if item == FIRST {
            "Source".into()
        } else {
            format!("Target {}", item.get()).into()
        })
    }

    fn ui(&mut self, item: ItemId, ui: &mut Ui) -> crate::PaneResponse {
        ui.label(format!("Content {}", item.get()));
        crate::PaneResponse::default()
    }
}

fn frame(
    context: &Context,
    dockspace: &mut Dockspace,
    time: f64,
    events: Vec<Event>,
) -> egui::FullOutput {
    present(run(context, dockspace, time, events, None))
}

fn present(output: crate::DockspaceOutput) -> egui::FullOutput {
    let (mut output, receipt) = output.into_parts();
    receipt.report(crate::SurfacePresentationResult::Presented);
    output.textures_delta.clear();
    output
}

fn run(
    context: &Context,
    dockspace: &mut Dockspace,
    time: f64,
    events: Vec<Event>,
    blocker: Option<Pos2>,
) -> crate::DockspaceOutput {
    let mut raw = input(events);
    raw.time = Some(time);
    crate::run_ui(context, raw, |ui| {
        let response = dockspace
            .show_single_surface(SURFACE, ui, &mut OverflowPanes)
            .unwrap();
        assert!(response.close_request_events().is_empty());
        if let Some(point) = blocker {
            let bounds = Rect::from_center_size(point, vec2(25.0, 20.0));
            let blocker = ui.interact(
                bounds,
                egui::Id::unique("tab-strip-blocker"),
                egui::Sense::click_and_drag(),
            );
            assert!(blocker.interact_rect.contains(point));
        }
    })
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "the core viewport is bounded by the finite egui test surface"
)]
fn overflow(dockspace: &mut Dockspace) -> (Rect, f64, f64) {
    let mut frame = dockspace.session.begin_host_frame().unwrap();
    let plan = frame.paint_plan(SURFACE).unwrap().unwrap();
    let mut result = None;
    let mut controls = Vec::new();
    plan.visit_surface_program(|step| {
        if let Step::Operation {
            operation: Operation::TabBar(bar),
            ..
        } = step
            && bar.members().any(|member| member.item() == Some(TARGET))
        {
            let rect = bar.viewport();
            result = Some((
                bar.visual_id(),
                Rect::from_min_max(
                    Pos2::new(rect.x() as f32, rect.y() as f32),
                    Pos2::new(rect.max().x() as f32, rect.max().y() as f32),
                ),
                bar.scroll_offset(),
                bar.maximum_scroll_offset(),
            ));
        }
        if let Step::Operation {
            operation: Operation::TabStripControl(control),
            ..
        } = step
        {
            controls.push((control.tab_bar_visual_id(), control.hit_bounds()));
        }
        Ok::<(), ()>(())
    })
    .unwrap();
    let (bar, mut viewport, offset, maximum) = result.unwrap();
    let middle = viewport.center().x;
    for (_, hit) in controls.into_iter().filter(|(owner, _)| *owner == bar) {
        if hit.max().x() <= f64::from(viewport.min.x) || hit.x() >= f64::from(viewport.max.x) {
            continue;
        }
        if hit.x() + hit.width() * 0.5 < f64::from(middle) {
            viewport.min.x = viewport.min.x.max(hit.max().x() as f32);
        } else {
            viewport.max.x = viewport.max.x.min(hit.x() as f32);
        }
    }
    (viewport, offset, maximum)
}

fn setup() -> (Context, Dockspace, Pos2) {
    setup_with_profile(24.0, 160.0)
}

fn setup_with_profile(edge_band: f32, tab_width: f32) -> (Context, Dockspace, Pos2) {
    let context = Context::default();
    context.enable_accesskit();
    context.options_mut(|options| options.max_passes = 1.try_into().unwrap());
    let layout = DockspaceLayout::new([DockspaceSurfaceLayout::new(
        SURFACE,
        DockspaceRootLayout::new(
            ROOT,
            DockspaceNode::equal_split(
                DockspaceAxis::Horizontal,
                [
                    DockspaceNode::tabs([FIRST]),
                    DockspaceNode::tabs((10..22).map(ItemId::new)),
                ],
            )
            .unwrap(),
        ),
    )])
    .unwrap();
    let style = DockStyle {
        tab_min_width: tab_width,
        tab_max_width: tab_width,
        tab_strip_edge_scroll_band: edge_band,
        ..DockStyle::default()
    };
    let mut dockspace = Dockspace::builder("stationary-overflow-product", layout)
        .style(style)
        .build()
        .unwrap();
    let mut source = None;
    for index in 0..8 {
        let output = frame(
            &context,
            &mut dockspace,
            f64::from(index) * 0.05,
            Vec::new(),
        );
        source = try_tab_rect(&output, "Source")
            .map(|rect| rect.center())
            .or(source);
    }
    let source = source.unwrap();
    (context, dockspace, source)
}

#[test]
fn stationary_drag_over_arrow_repeats_after_presented_output_without_selecting_or_focusing() {
    let (context, mut dockspace, source) = setup();
    let (viewport, initial, maximum) = overflow(&mut dockspace);
    assert!(maximum > 80.0);
    let output = frame(&context, &mut dockspace, 0.5, Vec::new());
    let edge = button_center(&output, "Scroll tabs forward");
    assert!(edge.x > viewport.max.x);
    let before = dockspace.version();
    frame(
        &context,
        &mut dockspace,
        1.0,
        vec![Event::PointerMoved(source), pointer_button(source, true)],
    );
    let focus_before = context.memory(|memory| memory.focused());
    frame(
        &context,
        &mut dockspace,
        1.01,
        vec![Event::PointerMoved(edge)],
    );
    let wake = dockspace
        .session
        .pointer_continuation()
        .expect("the overflow edge schedules one finite action");
    assert_eq!(wake.deadline(), std::time::Duration::from_millis(1060));
    frame(&context, &mut dockspace, 1.059, Vec::new());
    assert_eq!(overflow(&mut dockspace).1, initial);
    frame(&context, &mut dockspace, 1.06, Vec::new());
    let step = overflow(&mut dockspace).1 - initial;
    assert!((20.0..40.0).contains(&step));
    assert!(dockspace.session.has_active_gesture());
    assert_eq!(dockspace.version(), before);
    assert!(dockspace.view().item(TARGET).unwrap().is_active());
    assert_eq!(context.memory(|memory| memory.focused()), focus_before);
    // The next product run accepts the exact newly painted scroll geometry.
    frame(&context, &mut dockspace, 1.08, Vec::new());
    let second = dockspace.session.pointer_continuation().unwrap();
    assert_eq!(second.deadline(), std::time::Duration::from_millis(1110));
    assert_ne!(second.token(), wake.token());
    frame(&context, &mut dockspace, 1.11, Vec::new());
    assert_eq!(overflow(&mut dockspace).1, initial + step * 2.0);
    assert_eq!(dockspace.version(), before);
    assert!(dockspace.view().item(TARGET).unwrap().is_active());
    assert_eq!(context.memory(|memory| memory.focused()), focus_before);
    frame(
        &context,
        &mut dockspace,
        1.12,
        vec![Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }],
    );
    assert!(!dockspace.session.has_active_gesture());
    assert!(dockspace.session.pointer_continuation().is_none());
    frame(
        &context,
        &mut dockspace,
        1.2,
        vec![pointer_button(edge, false)],
    );
    assert_eq!(dockspace.version(), before);
}

#[test]
fn renderer_result_wakes_the_idle_host_to_accept_the_next_edge_scroll_output() {
    let (context, mut dockspace, source) = setup();
    let (viewport, _, _) = overflow(&mut dockspace);
    let edge = Pos2::new(viewport.max.x - 2.0, viewport.max.y - 2.0);
    frame(
        &context,
        &mut dockspace,
        1.0,
        vec![Event::PointerMoved(source), pointer_button(source, true)],
    );
    frame(
        &context,
        &mut dockspace,
        1.01,
        vec![Event::PointerMoved(edge)],
    );
    frame(&context, &mut dockspace, 1.02, Vec::new());
    frame(&context, &mut dockspace, 1.03, Vec::new());
    assert!(
        dockspace.session.pointer_continuation().is_some(),
        "the initial edge challenge must survive equivalent idle repaints"
    );
    let (output, receipt) = run(&context, &mut dockspace, 1.06, Vec::new(), None).into_parts();
    output.drop_without_applying_deltas();
    let step = overflow(&mut dockspace).1;
    assert!(step > 0.0 && step <= 20.0);
    assert!(dockspace.session.pointer_continuation().is_none());
    let mut pending = Vec::new();
    let mut idle = false;
    for index in 0..16 {
        let (output, receipt) = run(
            &context,
            &mut dockspace,
            1.1 + f64::from(index) * 0.05,
            Vec::new(),
            None,
        )
        .into_parts();
        idle = output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
            == std::time::Duration::MAX;
        output.drop_without_applying_deltas();
        pending.push(receipt);
        if idle {
            break;
        }
    }
    assert!(
        idle,
        "an unpresented stationary action must not spin the host"
    );
    let wakes = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = wakes.clone();
    context.set_request_repaint_callback(move |_| {
        observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    });
    receipt.report(crate::SurfacePresentationResult::Presented);
    assert!(
        wakes.load(std::sync::atomic::Ordering::Relaxed) > 0,
        "the exact renderer result must wake the otherwise idle host"
    );
    // Settle the produced same-scene emissions in their existing order.
    for receipt in pending {
        receipt.report(crate::SurfacePresentationResult::Presented);
    }
    frame(&context, &mut dockspace, 2.0, Vec::new());
    assert_eq!(overflow(&mut dockspace).1, step * 2.0);
}

#[test]
fn a_presented_tab_strip_blocker_revokes_both_kinds_of_stationary_deadline() {
    use std::time::Duration;

    let inactive = ItemId::new(11);
    for edge_scroll in [false, true] {
        // Both initial tabs fit between the reserved arrows, so selecting the
        // second tab exercises hover dwell without also requiring a reveal.
        let (context, mut dockspace, source) = setup_with_profile(24.0, 132.0);
        let (_, initial_offset, maximum) = overflow(&mut dockspace);
        assert!(maximum > 40.0);
        let output = frame(&context, &mut dockspace, 0.5, Vec::new());
        let point = if edge_scroll {
            button_center(&output, "Scroll tabs forward")
        } else {
            try_tab_rect(&output, "Target 11").unwrap().center()
        };
        let before = dockspace.version();
        frame(
            &context,
            &mut dockspace,
            1.0,
            vec![Event::PointerMoved(source), pointer_button(source, true)],
        );
        frame(
            &context,
            &mut dockspace,
            1.01,
            vec![Event::PointerMoved(point)],
        );
        let old = dockspace.session.pointer_continuation().unwrap();
        let delay = if edge_scroll { 50 } else { 150 };
        assert_eq!(old.deadline(), Duration::from_millis(1010 + delay));

        for time in [1.02, 1.03, 1.04] {
            present(run(&context, &mut dockspace, time, Vec::new(), Some(point)));
        }
        assert!(dockspace.session.pointer_continuation().is_none());
        present(run(&context, &mut dockspace, 1.2, Vec::new(), Some(point)));
        assert!(dockspace.session.pointer_continuation().is_none());
        assert!(dockspace.has_active_gesture());
        assert!(context.input(|input| input.pointer.primary_down()));
        assert!(dockspace.view().item(TARGET).unwrap().is_active());
        assert_eq!(overflow(&mut dockspace).1, initial_offset);
        assert_eq!(dockspace.version(), before);

        for time in [1.21, 1.22, 1.23] {
            frame(&context, &mut dockspace, time, Vec::new());
        }
        assert!(dockspace.session.pointer_continuation().is_none());
        assert_eq!(overflow(&mut dockspace).1, initial_offset);
        assert_eq!(dockspace.version(), before);

        frame(
            &context,
            &mut dockspace,
            1.3,
            vec![Event::PointerMoved(point - vec2(1.0, 0.0))],
        );
        let fresh = dockspace.session.pointer_continuation().unwrap();
        assert_ne!(fresh.token(), old.token());
        assert_eq!(fresh.deadline(), Duration::from_millis(1300 + delay));
        let output = frame(
            &context,
            &mut dockspace,
            fresh.deadline().as_secs_f64(),
            Vec::new(),
        );
        if edge_scroll {
            assert!((20.0..40.0).contains(&(overflow(&mut dockspace).1 - initial_offset)));
            assert_eq!(dockspace.version(), before);
        } else {
            assert!(dockspace.view().item(inactive).unwrap().is_active());
            assert_eq!(overflow(&mut dockspace).1, initial_offset);
        }
        assert!(dockspace.has_active_gesture());
        let target = try_tab_rect(&output, "Target 11").unwrap().center();
        let version_before_drop = dockspace.version();
        frame(
            &context,
            &mut dockspace,
            1.5,
            vec![Event::PointerMoved(target)],
        );
        frame(
            &context,
            &mut dockspace,
            1.51,
            vec![pointer_button(target, false)],
        );
        for time in [1.6, 1.7, 1.8] {
            frame(&context, &mut dockspace, time, Vec::new());
        }
        let view = dockspace.view();
        let tabs = view.item(inactive).unwrap().tabs().unwrap();
        assert_eq!(tabs.items().filter(|&item| item == FIRST).count(), 1);
        assert_eq!(tabs.items().count(), 13);
        assert_ne!(dockspace.version(), version_before_drop);
        assert!(!dockspace.has_active_gesture());
        let delivered = dockspace.version();
        frame(
            &context,
            &mut dockspace,
            1.9,
            vec![pointer_button(target, false)],
        );
        frame(&context, &mut dockspace, 2.0, Vec::new());
        assert_eq!(dockspace.version(), delivered);
    }
}

fn button_center(output: &egui::FullOutput, label: &str) -> Pos2 {
    let bounds = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find_map(|(_, node)| {
            (node.role() == Role::Button && node.label() == Some(label))
                .then(|| node.bounds())
                .flatten()
        })
        .unwrap_or_else(|| panic!("the button {label:?} must expose its bounds"));
    Pos2::new(
        ((bounds.x0 + bounds.x1) * 0.5) as f32,
        ((bounds.y0 + bounds.y1) * 0.5) as f32,
    )
}

fn semantic_action(output: &egui::FullOutput, role: Role, label: &str) -> Event {
    let (target_node, node) = output
        .platform_output
        .accesskit_update
        .as_ref()
        .unwrap()
        .nodes
        .iter()
        .find(|(_, node)| node.role() == role && node.label() == Some(label))
        .unwrap_or_else(|| panic!("current control {label:?} must be emitted"));
    assert!(node.supports_action(egui::accesskit::Action::Click));
    Event::AccessKitActionRequest(egui::accesskit::ActionRequest {
        action: egui::accesskit::Action::Click,
        target_tree: egui::accesskit::TreeId::ROOT,
        target_node: *target_node,
        data: None,
    })
}

#[test]
fn edge_scroll_yields_to_explicit_scroll_then_menu_selection_and_reveal() {
    let (context, mut dockspace, source) = setup();
    let (viewport, _, _) = overflow(&mut dockspace);
    let edge = Pos2::new(viewport.max.x - 2.0, viewport.max.y - 2.0);
    let original = dockspace.version();
    frame(
        &context,
        &mut dockspace,
        1.0,
        vec![Event::PointerMoved(source), pointer_button(source, true)],
    );
    frame(
        &context,
        &mut dockspace,
        1.01,
        vec![Event::PointerMoved(edge)],
    );
    let wake = dockspace.session.pointer_continuation().unwrap();
    assert_eq!(wake.deadline(), std::time::Duration::from_millis(1060));
    frame(&context, &mut dockspace, 1.06, Vec::new());
    let edge_scroll_offset = overflow(&mut dockspace).1;
    assert!(edge_scroll_offset > 0.0 && edge_scroll_offset <= 20.0);
    let output = frame(&context, &mut dockspace, 1.08, Vec::new());
    assert!(dockspace.session.pointer_continuation().is_some());
    let manual = semantic_action(&output, Role::Button, "Scroll tabs forward");
    frame(&context, &mut dockspace, 1.09, vec![manual]);
    let output = frame(&context, &mut dockspace, 1.1, Vec::new());
    assert!(dockspace.session.pointer_continuation().is_none());
    let offset = overflow(&mut dockspace).1;
    assert!(
        offset > edge_scroll_offset,
        "manual scroll uses its own aligned offset"
    );
    assert_eq!(dockspace.version(), original);
    assert!(dockspace.view().item(TARGET).unwrap().is_active());
    assert!(dockspace.session.has_active_gesture());
    frame(&context, &mut dockspace, 1.2, Vec::new());
    assert_eq!(overflow(&mut dockspace).1, offset);
    assert!(dockspace.session.pointer_continuation().is_none());
    let open = semantic_action(&output, Role::Button, "List tabs");
    frame(&context, &mut dockspace, 1.3, vec![open]);
    let mut output = frame(&context, &mut dockspace, 1.31, Vec::new());
    for index in 0..4 {
        if output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| node.role() == Role::MenuItem && node.label() == Some("Target 20"))
        {
            break;
        }
        output = frame(
            &context,
            &mut dockspace,
            1.32 + f64::from(index) * 0.01,
            Vec::new(),
        );
    }
    assert!(dockspace.session.pointer_continuation().is_none());
    let select = semantic_action(&output, Role::MenuItem, "Target 20");
    frame(&context, &mut dockspace, 1.4, vec![select]);
    let mut visible = false;
    for index in 0..6 {
        let output = frame(
            &context,
            &mut dockspace,
            1.5 + f64::from(index) * 0.1,
            Vec::new(),
        );
        visible = output
            .platform_output
            .accesskit_update
            .as_ref()
            .unwrap()
            .nodes
            .iter()
            .any(|(_, node)| {
                node.role() == Role::Button && node.label() == Some("Close Target 20")
            });
        if visible {
            break;
        }
    }
    assert!(dockspace.view().item(ItemId::new(20)).unwrap().is_active());
    assert!(
        visible,
        "menu selection owns reveal and restores an operable close control"
    );
    assert!(!dockspace.session.has_active_gesture());
    assert!(dockspace.session.pointer_continuation().is_none());
    let selected = dockspace.version();
    let final_offset = overflow(&mut dockspace).1;
    frame(
        &context,
        &mut dockspace,
        2.2,
        vec![pointer_button(edge, false)],
    );
    assert_eq!(dockspace.version(), selected);
    assert_eq!(overflow(&mut dockspace).1, final_offset);
}

#[test]
fn edge_scroll_does_not_cross_a_visible_close_control() {
    let (context, mut dockspace, source) = setup_with_profile(1_000.0, 200.0);
    let output = frame(&context, &mut dockspace, 1.0, Vec::new());
    let close_point = button_center(&output, "Close Target 10");
    let (viewport, _, maximum) = overflow(&mut dockspace);
    assert!(viewport.contains(close_point));
    assert!(close_point.x >= viewport.center().x);
    assert!(maximum > 40.0);
    let version = dockspace.version();
    frame(
        &context,
        &mut dockspace,
        1.1,
        vec![Event::PointerMoved(source), pointer_button(source, true)],
    );
    frame(
        &context,
        &mut dockspace,
        1.11,
        vec![Event::PointerMoved(close_point)],
    );
    frame(&context, &mut dockspace, 1.16, Vec::new());
    assert!(dockspace.session.pointer_continuation().is_none());
    assert_eq!(dockspace.version(), version);
    assert_eq!(overflow(&mut dockspace).1, 0.0);
    frame(
        &context,
        &mut dockspace,
        1.2,
        vec![
            Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            },
            pointer_button(close_point, false),
        ],
    );
    assert_eq!(dockspace.version(), version);
}
